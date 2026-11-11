//! Rules from settings: the person's own allow, ask, reject and delegate list.
//!
//! Rules are checked in the order written and the first one that matches decides. A rule matches
//! when all three of these hold:
//!
//! - its `tool` glob matches the tool's name (`*` stands for any run of characters);
//! - its `context`, if set, is where the call comes from (`main` or `overdub`);
//! - every entry in `matches` matches the field of the tool input it names.
//!
//! A `matches` value is one of:
//!
//! | Value | Matches |
//! | --- | --- |
//! | a string | a string field, as a glob where `*` is any run of characters (including `/` and spaces) |
//! | a string that starts and ends with `/` | a string field, as a regular expression found anywhere in it |
//! | `true`, `false`, a number, `null` | exactly that value (`null` also matches a missing field) |
//! | a list | any one of its entries |
//! | an object | a field that is an object (or list) whose named members match in turn |
//!
//! A field name may use dots to reach inside nested input: `options.force`, `files.0.path`.
//!
//! Limits: rules look at the tool input as text. A glob such as `git status*` also matches
//! `git status && git push`, so an `allow` rule on a command should be an anchored regular
//! expression if it is meant to be exact. Regular expressions are Rust's `regex` syntax:
//! look-around and back-references are refused when the gate is built, not silently ignored.

use crate::error::GateError;
use recode_core::config::{GateRule, RuleAction};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Who is asking to run the tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Caller {
    /// The take's own agent.
    Main,
    /// A helper agent started by the take.
    Overdub,
}

impl Caller {
    /// The name used in settings (`context`) and passed to hooks and delegates.
    pub fn as_str(self) -> &'static str {
        match self {
            Caller::Main => "main",
            Caller::Overdub => "overdub",
        }
    }
}

/// Which rule matched a call, and what it says to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleMatch {
    /// Position of the rule in `gate.rules`, counting from 0.
    pub index: usize,
    /// What the rule says to do.
    pub action: RuleAction,
    /// For `delegate`: the program to ask.
    pub to: Option<String>,
    /// For `reject`: what the model is told.
    pub message: Option<String>,
}

enum Condition {
    Glob(String),
    Regex(Regex),
    Literal(Value),
    Any(Vec<Condition>),
    Members(Vec<(String, Condition)>),
}

struct Compiled {
    tool: String,
    context: Option<Caller>,
    fields: Vec<(String, Condition)>,
    action: RuleAction,
    to: Option<String>,
    message: Option<String>,
}

/// The compiled rule list.
pub struct RuleSet {
    rules: Vec<Compiled>,
}

impl RuleSet {
    /// Check and compile every rule. The first rule that cannot be used is reported; nothing is
    /// skipped.
    pub fn new(rules: &[GateRule]) -> Result<RuleSet, GateError> {
        let mut compiled = Vec::with_capacity(rules.len());
        for (index, rule) in rules.iter().enumerate() {
            let bad = |reason: String| GateError::BadRule { index, reason };
            if rule.tool.trim().is_empty() {
                return Err(bad("`tool` is empty".to_string()));
            }
            let context = match rule.context.as_deref() {
                None => None,
                Some("main") => Some(Caller::Main),
                Some("overdub") => Some(Caller::Overdub),
                Some(other) => {
                    return Err(bad(format!(
                        "`context` is `{other}`; it must be `main` or `overdub`"
                    )));
                }
            };
            let to = rule
                .to
                .as_deref()
                .map(str::trim)
                .filter(|to| !to.is_empty());
            if rule.action == RuleAction::Delegate && to.is_none() {
                return Err(bad(
                    "`delegate` needs `to`: the program that decides".to_string()
                ));
            }
            let mut fields = Vec::with_capacity(rule.matches.len());
            for (field, value) in &rule.matches {
                let condition =
                    compile(value).map_err(|reason| bad(format!("`matches.{field}`: {reason}")))?;
                fields.push((field.clone(), condition));
            }
            compiled.push(Compiled {
                tool: rule.tool.trim().to_string(),
                context,
                fields,
                action: rule.action,
                to: to.map(str::to_string),
                message: rule.message.clone().filter(|m| !m.trim().is_empty()),
            });
        }
        Ok(RuleSet { rules: compiled })
    }

    /// How many rules there are.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Whether there are no rules.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// The first rule that matches this call, if any. Pure: delegates are not run here.
    pub fn first_match(&self, tool: &str, input: &Value, caller: Caller) -> Option<RuleMatch> {
        self.rules
            .iter()
            .enumerate()
            .find(|(_, rule)| {
                wildcard(&rule.tool, tool)
                    && rule.context.is_none_or(|context| context == caller)
                    && rule
                        .fields
                        .iter()
                        .all(|(field, condition)| holds(condition, lookup(input, field)))
            })
            .map(|(index, rule)| RuleMatch {
                index,
                action: rule.action,
                to: rule.to.clone(),
                message: rule.message.clone(),
            })
    }

    /// One line per rule, for the posture report.
    pub fn describe(&self) -> Vec<String> {
        self.rules
            .iter()
            .enumerate()
            .map(|(index, rule)| {
                let action = match rule.action {
                    RuleAction::Allow => "allow".to_string(),
                    RuleAction::Ask => "ask".to_string(),
                    RuleAction::Reject => "reject".to_string(),
                    RuleAction::Delegate => {
                        format!("delegate to `{}`", rule.to.as_deref().unwrap_or("?"))
                    }
                };
                let mut line = format!("{index}: {action} `{}`", rule.tool);
                if !rule.fields.is_empty() {
                    let names: Vec<&str> = rule.fields.iter().map(|(f, _)| f.as_str()).collect();
                    line.push_str(&format!(" when {} matches", names.join(" and ")));
                }
                if let Some(context) = rule.context {
                    line.push_str(&format!(" ({} only)", context.as_str()));
                }
                line
            })
            .collect()
    }
}

fn compile(value: &Value) -> Result<Condition, String> {
    match value {
        Value::String(text) => {
            if text.len() >= 2 && text.starts_with('/') && text.ends_with('/') {
                let source = &text[1..text.len() - 1];
                Regex::new(source).map(Condition::Regex).map_err(|error| {
                    format!("`{text}` is not a usable regular expression: {error}")
                })
            } else {
                Ok(Condition::Glob(text.clone()))
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                return Err("an empty list can never match".to_string());
            }
            items
                .iter()
                .map(compile)
                .collect::<Result<Vec<_>, _>>()
                .map(Condition::Any)
        }
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| compile(value).map(|condition| (key.clone(), condition)))
            .collect::<Result<Vec<_>, _>>()
            .map(Condition::Members),
        literal => Ok(Condition::Literal(literal.clone())),
    }
}

fn holds(condition: &Condition, value: Option<&Value>) -> bool {
    match condition {
        Condition::Glob(pattern) => value
            .and_then(Value::as_str)
            .is_some_and(|text| wildcard(pattern, text)),
        Condition::Regex(regex) => value
            .and_then(Value::as_str)
            .is_some_and(|text| regex.is_match(text)),
        Condition::Literal(Value::Null) => value.is_none_or(Value::is_null),
        Condition::Literal(literal) => value.is_some_and(|found| same_literal(literal, found)),
        Condition::Any(options) => options.iter().any(|option| holds(option, value)),
        Condition::Members(members) => value.is_some_and(|found| {
            (found.is_object() || found.is_array())
                && members
                    .iter()
                    .all(|(key, condition)| holds(condition, lookup(found, key)))
        }),
    }
}

/// Numbers compare by value, so `1` matches `1.0`.
fn same_literal(wanted: &Value, found: &Value) -> bool {
    match (wanted.as_f64(), found.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => wanted == found,
    }
}

/// Find a field by name. The whole name is tried first, so a key that really contains a dot
/// still works; then the name is split on dots and followed through objects and list indexes.
fn lookup<'a>(input: &'a Value, field: &str) -> Option<&'a Value> {
    if let Some(found) = step(input, field) {
        return Some(found);
    }
    let mut current = input;
    for part in field.split('.') {
        current = step(current, part)?;
    }
    Some(current)
}

fn step<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map.get(key),
        Value::Array(items) => key.parse::<usize>().ok().and_then(|index| items.get(index)),
        _ => None,
    }
}

/// Match `text` against a pattern in which `*` stands for any run of characters, including none.
/// Every other character must match exactly. The whole of `text` must be covered.
pub fn wildcard(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    // Where the last `*` was, and how much text it had swallowed when we moved past it.
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, t));
            p += 1;
        } else if p < pattern.len() && pattern[p] == text[t] {
            p += 1;
            t += 1;
        } else if let Some((star_p, star_t)) = star {
            // Let the last `*` take one more character and try again from there.
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, star_t + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules(value: Value) -> Result<RuleSet, GateError> {
        let rules: Vec<GateRule> = serde_json::from_value(value).unwrap();
        RuleSet::new(&rules)
    }

    #[test]
    fn wildcard_table() {
        let cases: &[(&str, &str, bool)] = &[
            ("*", "", true),
            ("*", "anything at all", true),
            ("", "", true),
            ("", "x", false),
            ("execute_command", "execute_command", true),
            ("execute_command", "execute_commands", false),
            ("mcp__*", "mcp__github__create_issue", true),
            ("mcp__*", "mcp_", false),
            ("mcp__*__read*", "mcp__fs__read_file", true),
            ("*_file", "write_file", true),
            ("*_file", "write_files", false),
            ("git push*", "git push origin main", true),
            ("git push*", "git pull", false),
            ("*git*push*", "cd x && git -C y push", true),
            ("a*b*c", "aXXbYYc", true),
            ("a*b*c", "aXXbYY", false),
            ("a**b", "ab", true),
            ("*.rs", "src/deep/main.rs", true),
            ("src/*", "src/a/b/c", true),
            ("*a*a*a*", "aa", false),
            ("multi*line", "multi\nline", true),
            ("ünï*", "ünïcode", true),
            ("a?c", "abc", false),
            ("a?c", "a?c", true),
            ("[x]", "[x]", true),
        ];
        for (pattern, text, want) in cases {
            assert_eq!(wildcard(pattern, text), *want, "{pattern:?} vs {text:?}");
        }
    }

    #[test]
    fn first_matching_rule_wins() {
        let set = rules(json!([
            {"tool": "execute_command", "matches": {"command": "git push*"}, "action": "ask"},
            {"tool": "execute_command", "matches": {"command": "git *"}, "action": "allow"},
            {"tool": "execute_command", "action": "reject", "message": "no shell"},
            {"tool": "*", "action": "allow"}
        ]))
        .unwrap();
        let run = |command: &str| {
            set.first_match(
                "execute_command",
                &json!({"command": command}),
                Caller::Main,
            )
            .unwrap()
        };
        assert_eq!(run("git push origin").index, 0);
        assert_eq!(run("git push origin").action, RuleAction::Ask);
        assert_eq!(run("git status").index, 1);
        assert_eq!(run("ls").index, 2);
        assert_eq!(run("ls").message.as_deref(), Some("no shell"));
        let other = set
            .first_match("read_file", &json!({"path": "a"}), Caller::Main)
            .unwrap();
        assert_eq!((other.index, other.action), (3, RuleAction::Allow));
        assert_eq!(set.len(), 4);
    }

    #[test]
    fn no_rule_means_no_opinion() {
        let set = rules(json!([
            {"tool": "write_file", "matches": {"path": "*.md"}, "action": "allow"}
        ]))
        .unwrap();
        assert!(
            set.first_match("write_file", &json!({"path": "a.rs"}), Caller::Main)
                .is_none()
        );
        assert!(
            set.first_match("edit_file", &json!({"path": "a.md"}), Caller::Main)
                .is_none()
        );
        assert!(
            set.first_match("write_file", &json!({}), Caller::Main)
                .is_none()
        );
        assert!(RuleSet::new(&[]).unwrap().is_empty());
    }

    #[test]
    fn matcher_kinds() {
        let set = rules(json!([
            {"tool": "t", "matches": {"cmd": "/^git (status|log|diff)$/"}, "action": "allow"},
            {"tool": "t", "matches": {"cmd": ["*python *", "/\\bnode\\b/"]}, "action": "reject"},
            {"tool": "t", "matches": {"force": true}, "action": "ask"},
            {"tool": "t", "matches": {"count": 3}, "action": "ask"},
            {"tool": "t", "matches": {"missing": null, "cmd": "special"}, "action": "ask"},
            {"tool": "t", "matches": {"options": {"mode": "fast", "level": [1, 2]}}, "action": "ask"},
            {"tool": "t", "matches": {"options.deep.flag": true}, "action": "ask"},
            {"tool": "t", "matches": {"files.1.path": "*.lock"}, "action": "ask"},
            {"tool": "t", "matches": {"dotted.key": "literal"}, "action": "ask"}
        ]))
        .unwrap();
        let hit = |input: Value| {
            set.first_match("t", &input, Caller::Main)
                .map(|found| found.index)
        };
        // Regular expressions: anchors are honoured, and without them the search is anywhere.
        assert_eq!(hit(json!({"cmd": "git status"})), Some(0));
        assert_eq!(hit(json!({"cmd": "git status --short"})), None);
        assert_eq!(hit(json!({"cmd": "run node now"})), Some(1));
        assert_eq!(hit(json!({"cmd": "nodejs"})), None);
        // Lists: any entry.
        assert_eq!(hit(json!({"cmd": "x python y"})), Some(1));
        // String patterns only match strings.
        assert_eq!(hit(json!({"cmd": 5})), None);
        assert_eq!(hit(json!({"cmd": ["git status"]})), None);
        // Literals.
        assert_eq!(hit(json!({"force": true})), Some(2));
        assert_eq!(hit(json!({"force": false})), None);
        assert_eq!(hit(json!({"force": "true"})), None);
        assert_eq!(hit(json!({"count": 3})), Some(3));
        assert_eq!(hit(json!({"count": 3.0})), Some(3));
        assert_eq!(hit(json!({"count": 4})), None);
        // `null` matches a missing field and an explicit null.
        assert_eq!(hit(json!({"cmd": "special"})), Some(4));
        assert_eq!(hit(json!({"cmd": "special", "missing": null})), Some(4));
        assert_eq!(hit(json!({"cmd": "special", "missing": 1})), None);
        // Nested objects and dotted names.
        assert_eq!(
            hit(json!({"options": {"mode": "fast", "level": 2, "extra": 1}})),
            Some(5)
        );
        assert_eq!(hit(json!({"options": {"mode": "fast", "level": 9}})), None);
        assert_eq!(hit(json!({"options": "fast"})), None);
        assert_eq!(hit(json!({"options": {"deep": {"flag": true}}})), Some(6));
        assert_eq!(
            hit(json!({"files": [{"path": "a"}, {"path": "Cargo.lock"}]})),
            Some(7)
        );
        assert_eq!(hit(json!({"files": [{"path": "Cargo.lock"}]})), None);
        // A key that really contains a dot is found before the name is split.
        assert_eq!(hit(json!({"dotted.key": "literal"})), Some(8));
        assert_eq!(hit(json!({"dotted": {"key": "literal"}})), Some(8));
    }

    #[test]
    fn context_limits_a_rule() {
        let set = rules(json!([
            {"tool": "execute_command", "action": "reject", "context": "overdub"},
            {"tool": "execute_command", "action": "allow", "context": "main"}
        ]))
        .unwrap();
        let input = json!({"command": "ls"});
        assert_eq!(
            set.first_match("execute_command", &input, Caller::Overdub)
                .unwrap()
                .action,
            RuleAction::Reject
        );
        assert_eq!(
            set.first_match("execute_command", &input, Caller::Main)
                .unwrap()
                .action,
            RuleAction::Allow
        );
    }

    #[test]
    fn rules_that_cannot_be_used_are_refused() {
        let cases = [
            (
                json!([{"tool": "x", "action": "allow", "context": "thread"}]),
                "context",
            ),
            (json!([{"tool": "x", "action": "delegate"}]), "delegate"),
            (
                json!([{"tool": "x", "action": "delegate", "to": "  "}]),
                "delegate",
            ),
            (
                json!([{"tool": "x", "matches": {"a": "/(unclosed/"}, "action": "ask"}]),
                "regular expression",
            ),
            (
                json!([{"tool": "x", "matches": {"a": "/(?=look)ahead/"}, "action": "ask"}]),
                "regular expression",
            ),
            (
                json!([{"tool": "x", "matches": {"a": []}, "action": "ask"}]),
                "empty list",
            ),
            (json!([{"tool": " ", "action": "ask"}]), "empty"),
        ];
        for (value, needle) in cases {
            let error = rules(value.clone()).err().unwrap();
            assert!(
                matches!(&error, GateError::BadRule { index: 0, reason } if reason.contains(needle)),
                "{value}: {error}"
            );
        }
        // The index points at the rule that is wrong.
        let error = rules(json!([
            {"tool": "ok", "action": "allow"},
            {"tool": "bad", "action": "delegate"}
        ]))
        .err()
        .unwrap();
        assert!(matches!(error, GateError::BadRule { index: 1, .. }));
    }

    #[test]
    fn rules_describe_themselves() {
        let set = rules(json!([
            {"tool": "execute_command", "matches": {"command": "git push*"}, "action": "ask", "context": "main"},
            {"tool": "*", "action": "delegate", "to": "policy-helper"}
        ]))
        .unwrap();
        let lines = set.describe();
        assert_eq!(
            lines[0],
            "0: ask `execute_command` when command matches (main only)"
        );
        assert_eq!(lines[1], "1: delegate to `policy-helper` `*`");
    }
}
