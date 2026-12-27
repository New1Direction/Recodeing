//! recode-redact@v1: redaction at persistence. The rules of `korg-redact@v1`, except that a value
//! which only says where a secret is kept is no secret.
//!
//! Adapted from the MIT-licensed `korg-ledger` Rust reference at commit
//! `6f8ef7f39e1a6c599819f10a9c9d796402efb8e2`; see `LICENSE-korg-redaction`.
//! Behavior is checked against the frozen vectors in `native/tests/vectors/redaction`, all of which
//! still hold, and against `tests/recode-redact-v1.json`, which Solo's copy of the rules
//! (`solo/src/redact.cpp`) is checked against too.
//!
//! # What is not a secret
//!
//! `korg-redact@v1` takes any value after a name such as `DB_PASSWORD` for a credential, so the safe
//! way to use one, `DB_PASSWORD = os.environ["DB_PASSWORD"]`, and a constant such as
//! `MIN_PASSWORD = 10` could not be written. Here these are left alone ([`names_a_place`]):
//!
//! | Where | Value |
//! | --- | --- |
//! | After `NAME=` or `NAME:` | `${NAME}` or `${{ path.name }}`, quoted or not |
//! | After `NAME=` or `NAME:` | A read of an environment variable by name ([`ENV_READS`]), with nothing but calls such as `.trim()` joined to it and no quoted text after it in the expression |
//! | After `NAME=` or `NAME:` | A whole number of at most four digits |
//! | After `NAME :=` or `NAME ==` | The same three |
//! | In `"password": "..."` | `${NAME}` or `${{ path.name }}`, and nothing else |
//! | In `scheme://user:...@` | `${NAME}`, and nothing else |
//!
//! A default next to the reference can be a real secret, so `${NAME:-text}` and
//! `process.env.NAME || "text"` are still findings.
//!
//! # Limits
//!
//! - A real password of one to four digits after `=` or `:` is not found.
//! - A label such as `"password": "Passwort"` is a finding: it has the shape of a passphrase.
//! - The value of an object member named like a secret is always a finding, a reference too.
//! - A password without a user in an address (`redis://:PASSWORD@host`), one with `/` or `[` in it, a token in
//!   place of the user and a private key of PuTTY or PGP are not found, nor is a key of a service such as GitLab,
//!   npm or Stripe that stands alone. A new rule here would also apply to what was saved before: a conversation is
//!   sent only if all of it is clean, so one that has such a text could never go on. The look at what goes out
//!   ([`crate::outgoing`]) knows the first four. [`redact_strict`] knows all of them: use it for a text that is made
//!   for others or for a search and is not sent to a model again.
//!
//! A chained event cannot be redacted after it is hashed (that is tampering), so
//! a producer MUST run [`redact`] on the record before hashing and
//! before anything touches disk. The policy is deterministic and idempotent
//! (`redact(redact(x)) == redact(x)`), and a value is redaction-clean iff
//! [`scan`] returns no findings.
//!
//! The patterns use ASCII classes only (no `\s`, `\b`, `\w`, or `(?i)`): the
//! `regex` crate and Python `re` disagree on their Unicode semantics, and a split
//! would let one implementation persist what the other would redact.

use regex::{Captures, Regex, RegexSet};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::sync::OnceLock;

mod strict;
#[cfg(test)]
mod tests;

pub use strict::{redact_strict, redact_strict_and};

/// Policy identifier recorded on every redacted event.
pub const POLICY: &str = "recode-redact@v1";

/// Tag key under `metadata.tags` that declares the policy a producer applied.
pub const TAG: &str = "korg.redaction";

/// Fields that are chain structure, never payload: excluded from redaction and
/// from the cleanliness lint.
pub const STRUCTURAL_FIELDS: &[&str] = &["prev_hash", "entry_hash", "event_sig"];

const SENSITIVE_KEYS: &[&str] = &[
    "authorization",
    "proxy_authorization",
    "cookie",
    "set_cookie",
    "api_key",
    "apikey",
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "private_key",
    "secret_key",
    "aws_secret_access_key",
    "credential",
    "credentials",
];

const SENSITIVE_KEY_SUFFIXES: &[&str] = &[
    "_api_key",
    "_apikey",
    "_secret",
    "_secret_key",
    "_private_key",
    "_password",
    "_passwd",
    "_passphrase",
    "_token",
];

/// One redaction: an RFC 6901 JSON pointer and the rule that fired there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub path: String,
    pub rule: &'static str,
}

/// The replacement text for a rule.
pub fn marker(rule: &str) -> String {
    format!("[REDACTED:{rule}]")
}

/// camelCase / kebab-case / spaced → snake_case, ASCII-lowercased
/// (`accessToken` → `access_token`, `X-Api-Key` → `x_api_key`, `APIKey` → `apikey`).
pub fn normalize_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    let mut prev: Option<char> = None;
    for c in key.chars() {
        if c.is_ascii_uppercase() {
            if prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit()) {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c == '-' || c == ' ' {
            out.push('_');
        } else {
            out.push(c);
        }
        prev = Some(c);
    }
    out
}

/// Whether an object member with this key holds a credential.
pub fn is_sensitive_key(key: &str) -> bool {
    let k = normalize_key(key);
    SENSITIVE_KEYS.contains(&k.as_str()) || SENSITIVE_KEY_SUFFIXES.iter().any(|s| k.ends_with(s))
}

type Replacer = fn(&Captures) -> String;
/// Whether a match, with what comes after it in its line, holds no secret after all.
type Harmless = fn(&Captures, &mut Line) -> bool;

struct Rule {
    id: &'static str,
    pat: String,
    /// Compiled when the rule first has something to replace: see [`Rule::regex`].
    re: OnceLock<Regex>,
    repl: Replacer,
    harmless: Harmless,
}

impl Rule {
    /// The rule's own expression. [`rule_set`] holds every rule and says which ones match, and most
    /// runs never see a credential, so each rule is compiled only once it is needed. Compiling all
    /// eleven costs about twice as much as compiling the set.
    #[expect(
        clippy::expect_used,
        reason = "fixed literal patterns; a test compiles every one"
    )]
    fn regex(&self) -> &Regex {
        self.re
            .get_or_init(|| Regex::new(&self.pat).expect("korg-redact@v1 pattern compiles"))
    }
}

/// Reads of an environment variable, up to the variable's name.
const ENV_READS: &[&str] = &[
    "process.env.",
    "import.meta.env.",
    "process.env[",
    "os.environ[",
    "ENV[",
    "os.environ.get(",
    "os.getenv(",
    "os.Getenv(",
    "System.getenv(",
    "env::var(",
    "std::env::var(",
    "ENV.fetch(",
];

/// Whether an unfinished value could still turn out to be one that [`names_a_place`]. For a stream,
/// which must not show a value before the rest of its line is known.
pub fn may_name_a_place(value: &str) -> bool {
    let value = value.trim_start_matches(['=', ' ', '\t']);
    let bare = value.strip_prefix(['"', '\'']).unwrap_or(value);
    bare.is_empty()
        || bare.starts_with(|c: char| c == '$' || c.is_ascii_digit())
        || ENV_READS
            .iter()
            .any(|read| value.starts_with(read) || read.starts_with(value))
}

#[expect(
    clippy::expect_used,
    reason = "fixed literal patterns; the shared cases compile every one"
)]
fn place_patterns() -> &'static [Regex; 2] {
    static PLACES: OnceLock<[Regex; 2]> = OnceLock::new();
    PLACES.get_or_init(|| {
        let name = "[A-Za-z_][A-Za-z0-9_]*";
        let reference = format!(
            r"(?:\$\{{{name}\}}|\$\{{\{{[ \t]*[A-Za-z_][A-Za-z0-9_.\-]*[ \t]*\}}\}})"
        );
        // What may follow: brackets, then the end of the word, or the end of a text it is in.
        let end = r#"[)\]}]*(?:$|[ \t\r,;]|["'`][)\]}]*(?:$|[ \t\r,;]))"#;
        // After a read: calls such as `.trim()`, brackets, then anything but another text. That part can be
        // long, so it is looked at apart from this ([`Line::has_text_after`]).
        let calls = format!(r"[!?]?(?:\.{name}(?:\(\))?[!?]?)*[)\]}}]*");
        let rest = r"(?:$|[,;]|([ \t\r]))";
        let quoted = format!(r#"(?:"{name}"|'{name}')"#);
        let (mut plain, mut closed) = (Vec::new(), Vec::new());
        for read in ENV_READS {
            let start = regex::escape(read);
            match read.as_bytes().last() {
                Some(b'[') => closed.push(format!(r"{start}{quoted}\]")),
                Some(b'(') => closed.push(format!(r"{start}{quoted}\)")),
                _ => plain.push(format!("{start}{name}")),
            }
        }
        plain.append(&mut closed);
        let compile = |pattern: String| Regex::new(&pattern).expect("reference pattern compiles");
        [
            compile(format!(
                r#"^(?:={{1,2}}[ \t]+)?(?:(?:"{reference}"|'{reference}'|{reference}|[0-9]{{1,4}}){end}|(?:{}){calls}{rest})"#,
                plain.join("|")
            )),
            compile(format!("^{reference}$")),
        ]
    })
}

/// Whether the value that begins at `at` says where a secret is, or is a small number, and so is no secret
/// itself. See the [module](self) table.
fn names_a_place(line: &mut Line, at: usize) -> bool {
    let Some(found) = place_patterns()[0].captures(line.after(at)) else {
        return false;
    };
    found
        .get(1)
        .is_none_or(|blank| !line.has_text_after(at + blank.end()))
}

/// The lines of a text, asked about for one match after the other. Where a line and an expression in it end is
/// kept for the next match, so that a line is passed over once and not again for each match in it.
struct Line<'t> {
    text: &'t str,
    /// Where the line ends, and the place that this was looked up for.
    end: Option<(usize, usize)>,
    /// The same, for the next mark that ends an expression or begins a quoted text.
    mark: Option<(usize, usize)>,
    /// How many bytes were passed over to find those.
    passed: usize,
}

impl<'t> Line<'t> {
    fn of(text: &'t str) -> Self {
        Self {
            text,
            end: None,
            mark: None,
            passed: 0,
        }
    }

    /// What `known` says for `at`, or where `is_it` holds first from there, or the end of the text.
    fn next(
        &mut self,
        known: Option<(usize, usize)>,
        at: usize,
        is_it: fn(u8) -> bool,
    ) -> (usize, usize) {
        if let Some((from, end)) = known.filter(|(from, end)| (*from..=*end).contains(&at)) {
            return (from, end);
        }
        let rest = &self.text.as_bytes()[at..];
        let length = rest.iter().position(|byte| is_it(*byte));
        let length = length.unwrap_or(rest.len());
        self.passed += length;
        (at, at + length)
    }

    /// The rest of the line from `at` on.
    fn after(&mut self, at: usize) -> &'t str {
        let found = self.next(self.end, at, |byte| byte == b'\n');
        self.end = Some(found);
        &self.text[at..found.1]
    }

    /// Whether a quoted text follows after `at` in the same expression.
    fn has_text_after(&mut self, at: usize) -> bool {
        let found = self.next(self.mark, at, |byte| b"\"'`,;\n".contains(&byte));
        self.mark = Some(found);
        let mark = self.text.as_bytes().get(found.1);
        mark.is_some_and(|mark| b"\"'`".contains(mark))
    }
}

fn is_reference(value: &str) -> bool {
    place_patterns()[1].is_match(value)
}

// Leading "boundary": start of string or a non-[A-Za-z0-9_] char, captured and
// re-emitted (the regex crate has no look-behind).
const B: &str = r"(^|[^A-Za-z0-9_])";

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let r = |id: &'static str, pat: String, repl: Replacer| {
            let harmless: Harmless = match id {
                "env_assignment" => |c, line| {
                    c.get(3)
                        .is_some_and(|sign| names_a_place(line, sign.end()))
                },
                "json_secret_field" => |c, _| {
                    let value = c[0][c[1].len()..].trim_matches('"');
                    is_reference(value)
                },
                "url_credentials" => |c, _| {
                    let login = c[0][c[1].len()..].trim_end_matches('@');
                    let secret = login.split_once(':').map(|(_, secret)| secret);
                    secret.is_some_and(|secret| secret.starts_with("${") && is_reference(secret))
                },
                _ => |_, _| false,
            };
            Rule {
                id,
                pat,
                re: OnceLock::new(),
                repl,
                harmless,
            }
        };
        vec![
            r(
                "private_key_block",
                r"-----BEGIN[A-Z ]*PRIVATE KEY-----(?:[\s\S]*?-----END[A-Z ]*PRIVATE KEY-----|[\s\S]*)"
                    .to_string(),
                |_| marker("private_key_block"),
            ),
            r(
                "url_credentials",
                r"([A-Za-z][A-Za-z0-9+.\-]*://)[^ \t\r\n/:@\[\]]+:[^ \t\r\n/@\[\]]+@".to_string(),
                |c| format!("{}{}@", &c[1], marker("url_credentials")),
            ),
            r(
                "bearer_token",
                r"((?:Bearer|bearer|BEARER)[ \t]+)[A-Za-z0-9._~+/\-]{16,}=*".to_string(),
                |c| format!("{}{}", &c[1], marker("bearer_token")),
            ),
            r(
                "provider_api_key",
                format!(r"{B}sk-[A-Za-z0-9_\-]{{20,}}"),
                |c| format!("{}{}", &c[1], marker("provider_api_key")),
            ),
            r(
                "github_token",
                format!(r"{B}(?:gh[pousr]_[A-Za-z0-9]{{36,}}|github_pat_[A-Za-z0-9_]{{22,}})"),
                |c| format!("{}{}", &c[1], marker("github_token")),
            ),
            r(
                "slack_token",
                format!(r"{B}xox[abposr]-[A-Za-z0-9\-]{{10,}}"),
                |c| format!("{}{}", &c[1], marker("slack_token")),
            ),
            r(
                "aws_access_key_id",
                format!(r"{B}(?:AKIA|ASIA)[0-9A-Z]{{16}}"),
                |c| format!("{}{}", &c[1], marker("aws_access_key_id")),
            ),
            r(
                "google_api_key",
                format!(r"{B}AIza[0-9A-Za-z_\-]{{35}}"),
                |c| format!("{}{}", &c[1], marker("google_api_key")),
            ),
            r(
                "jwt",
                format!(r"{B}eyJ[A-Za-z0-9_\-]{{8,}}\.eyJ[A-Za-z0-9_\-]{{8,}}\.[A-Za-z0-9_\-]{{8,}}"),
                |c| format!("{}{}", &c[1], marker("jwt")),
            ),
            r(
                "env_assignment",
                format!(
                    r#"{B}([A-Z][A-Z0-9_]*(?:API_KEY|APIKEY|SECRET|SECRET_KEY|PASSWORD|PASSWD|TOKEN|PRIVATE_KEY|ACCESS_KEY))([ \t]*[=:][ \t]*)(?:"[^"\n]*"|'[^'\n]*'|[^ \t\r\n"',;&]+)"#
                ),
                |c| format!("{}{}{}{}", &c[1], &c[2], &c[3], marker("env_assignment")),
            ),
            r(
                "json_secret_field",
                r#"("(?:password|passwd|passphrase|secret|client_secret|api_key|apikey|access_token|refresh_token|auth_token|id_token|token|private_key|authorization)"[ \t]*:[ \t]*)"(?:[^"\\\n]|\\.)*""#
                    .to_string(),
                |c| format!("{}\"{}\"", &c[1], marker("json_secret_field")),
            ),
        ]
    })
}

#[expect(
    clippy::expect_used,
    reason = "fixed literal patterns; the frozen-vector test compiles every one"
)]
fn rule_set() -> &'static RegexSet {
    static SET: OnceLock<RegexSet> = OnceLock::new();
    SET.get_or_init(|| {
        let patterns: Vec<&str> = rules().iter().map(|r| r.pat.as_str()).collect();
        RegexSet::new(patterns).expect("korg-redact@v1 RegexSet compiles")
    })
}

#[expect(
    clippy::expect_used,
    reason = "fixed literal patterns; the frozen-vector test compiles every one"
)]
fn marker_re() -> &'static Regex {
    static M: OnceLock<Regex> = OnceLock::new();
    // The marker expression is a fixed literal and is exercised by the frozen-vector test.
    M.get_or_init(|| Regex::new(r"^\[REDACTED:[a-z_]+\]$").expect("marker pattern"))
}

/// How many of the value-pattern rules this process has compiled. For tests.
#[doc(hidden)]
pub fn compiled_rules() -> usize {
    rules().iter().filter(|r| r.re.get().is_some()).count()
}

/// Upper bound on rule-list passes. Real input reaches its fixed point in one or
/// two passes; hitting the bound leaves the string unclean, which a producer's
/// fail-closed gate (REDACTION.md R4) then refuses to persist.
pub const MAX_PASSES: usize = 8;

/// Fast zero-allocation prefilter returning whether `s` contains any value-pattern match. A match can
/// still be harmless: [`is_clean_str`] is exact.
pub fn has_value_findings(s: &str) -> bool {
    rule_set().is_match(s)
}

/// Borrow `s` directly when no rule matches; otherwise apply [`redact_string`].
pub fn redact_string_cow<'a>(s: &'a str) -> (Cow<'a, str>, Vec<&'static str>) {
    redact_and_tell(s, &mut |_, _| {})
}

/// [`redact_string_cow`], which gives `taken` each rule that matches and the text that it takes away. An
/// earlier rule can have left its marker in that text.
pub(crate) fn redact_and_tell<'a>(
    s: &'a str,
    taken: &mut dyn FnMut(&'static str, &str),
) -> (Cow<'a, str>, Vec<&'static str>) {
    let initial = rule_set().matches(s);
    if !initial.matched_any() {
        return (Cow::Borrowed(s), Vec::new());
    }
    let all_rules = rules();
    let mut cur: Cow<'a, str> = Cow::Borrowed(s);
    let mut fired: Vec<&'static str> = Vec::new();
    let mut matched_indices: Vec<usize> = initial.into_iter().collect();
    for pass in 0..MAX_PASSES {
        if pass > 0 {
            let next = rule_set().matches(cur.as_ref());
            if !next.matched_any() {
                break;
            }
            matched_indices.clear();
            matched_indices.extend(next);
        }
        let mut changed = false;
        for &idx in &matched_indices {
            let rule = &all_rules[idx];
            // The character before the match is there to find it, and is put back.
            let has_before = rule.pat.starts_with(B);
            let mut line = Line::of(cur.as_ref());
            let new = rule.regex().replace_all(cur.as_ref(), |c: &Captures| {
                if (rule.harmless)(c, &mut line) {
                    return c[0].to_string();
                }
                let new = (rule.repl)(c);
                if new != c[0] {
                    let before = c.get(1).filter(|_| has_before).map_or(0, |c| c.len());
                    taken(rule.id, &c[0][before..]);
                }
                new
            });
            if new.as_ref() != cur.as_ref() {
                if !fired.contains(&rule.id) {
                    fired.push(rule.id);
                }
                cur = Cow::Owned(new.into_owned());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let order = rule_ids();
    fired.sort_by_key(|r| order.iter().position(|x| x == r));
    (cur, fired)
}

/// Apply the value-pattern rules, in order, repeatedly until the string stops
/// changing (a fixed point — idempotent by construction even where one
/// replacement exposes a new match, e.g. two keys back to back). Returns the
/// redacted string and the ids of the rules that fired, in normative order.
pub fn redact_string(s: &str) -> (String, Vec<&'static str>) {
    let (out, fired) = redact_string_cow(s);
    (out.into_owned(), fired)
}

fn pointer_escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn keeps_under_sensitive_key(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(_) => true,
        Value::String(s) => s.is_empty() || marker_re().is_match(s),
        _ => false,
    }
}

fn redact_inner(v: &Value, path: &str, findings: &mut Vec<Finding>) -> Value {
    match v {
        Value::String(s) => {
            let (new, fired) = redact_string(s);
            for rule in fired {
                findings.push(Finding {
                    path: path.to_string(),
                    rule,
                });
            }
            Value::String(new)
        }
        Value::Array(a) => Value::Array(
            a.iter()
                .enumerate()
                .map(|(i, x)| redact_inner(x, &format!("{path}/{i}"), findings))
                .collect(),
        ),
        Value::Object(m) => {
            let mut out = Map::with_capacity(m.len());
            for (k, x) in m {
                let p = format!("{path}/{}", pointer_escape(k));
                if is_sensitive_key(k) && !keeps_under_sensitive_key(x) {
                    findings.push(Finding {
                        path: p,
                        rule: "sensitive_key",
                    });
                    out.insert(k.clone(), Value::String(marker("sensitive_key")));
                } else {
                    out.insert(k.clone(), redact_inner(x, &p, findings));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn scan_inner(v: &Value, path: &str, findings: &mut Vec<Finding>) {
    match v {
        Value::String(s) if has_value_findings(s) => {
            let (_, fired) = redact_string_cow(s);
            for rule in fired {
                findings.push(Finding {
                    path: path.to_string(),
                    rule,
                });
            }
        }
        Value::String(_) => {}
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                scan_inner(x, &format!("{path}/{i}"), findings);
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                let p = format!("{path}/{}", pointer_escape(k));
                if is_sensitive_key(k) && !keeps_under_sensitive_key(x) {
                    findings.push(Finding {
                        path: p,
                        rule: "sensitive_key",
                    });
                } else {
                    scan_inner(x, &p, findings);
                }
            }
        }
        _ => {}
    }
}

/// Fast short-circuiting exact cleanliness check for a single string without allocations on clean input.
pub fn is_clean_str(s: &str) -> bool {
    !has_value_findings(s) || redact_string_cow(s).1.is_empty()
}

/// Fast short-circuiting exact cleanliness check (`is_clean(v) == scan(v).is_empty()`),
/// without allocating JSON pointer paths or `Vec<Finding>`.
pub fn is_clean(value: &Value) -> bool {
    match value {
        Value::String(s) => is_clean_str(s),
        Value::Array(a) => a.iter().all(is_clean),
        Value::Object(m) => m
            .iter()
            .all(|(k, x)| (!is_sensitive_key(k) || keeps_under_sensitive_key(x)) && is_clean(x)),
        _ => true,
    }
}

/// Fast short-circuiting predicate checking whether `value` contains any finding without cloning.
pub fn has_findings(value: &Value) -> bool {
    match value {
        Value::String(s) => has_value_findings(s),
        Value::Array(a) => a.iter().any(has_findings),
        Value::Object(m) => m.iter().any(|(k, x)| {
            (is_sensitive_key(k) && !keeps_under_sensitive_key(x)) || has_findings(x)
        }),
        _ => false,
    }
}

/// Fast short-circuiting predicate checking a ledger record while ignoring [`STRUCTURAL_FIELDS`].
pub fn has_record_findings(record: &Value) -> bool {
    let Some(m) = record.as_object() else {
        return false;
    };
    m.iter()
        .filter(|(k, _)| !STRUCTURAL_FIELDS.contains(&k.as_str()))
        .any(|(k, x)| (is_sensitive_key(k) && !keeps_under_sensitive_key(x)) || has_findings(x))
}

/// Redact a JSON value under recode-redact@v1. Returns the redacted copy and one
/// finding per rule application. Object keys are never rewritten.
pub fn redact(value: &Value) -> (Value, Vec<Finding>) {
    let mut findings = Vec::new();
    let out = redact_inner(value, "", &mut findings);
    (out, findings)
}

/// Findings that [`redact`] would produce — empty iff `value` is clean.
pub fn scan(value: &Value) -> Vec<Finding> {
    if !has_findings(value) {
        return Vec::new();
    }
    let mut findings = Vec::new();
    scan_inner(value, "", &mut findings);
    findings
}

/// Normative rule order: `sensitive_key`, then the value-pattern rules.
pub fn rule_ids() -> Vec<&'static str> {
    std::iter::once("sensitive_key")
        .chain(rules().iter().map(|r| r.id))
        .collect()
}

/// Canonical finding order: JSON pointer (code point), then normative rule order.
/// Implementations iterate object members differently, so reported lists are
/// always sorted by this.
pub fn finding_order(a: &Finding, b: &Finding) -> std::cmp::Ordering {
    let ids = rule_ids();
    let idx = |r: &str| ids.iter().position(|x| *x == r).unwrap_or(usize::MAX);
    a.path
        .cmp(&b.path)
        .then_with(|| idx(a.rule).cmp(&idx(b.rule)))
}

/// Lint one persisted ledger record (flat or nested) for unredacted secrets,
/// ignoring the structural hash fields.
pub fn scan_record(record: &Value) -> Vec<Finding> {
    let Some(m) = record.as_object() else {
        return Vec::new();
    };
    if !has_record_findings(record) {
        return Vec::new();
    }
    let mut findings = Vec::new();
    for (k, x) in m {
        if STRUCTURAL_FIELDS.contains(&k.as_str()) {
            continue;
        }
        let p = format!("/{}", pointer_escape(k));
        if is_sensitive_key(k) && !keeps_under_sensitive_key(x) {
            findings.push(Finding {
                path: p,
                rule: "sensitive_key",
            });
        } else {
            scan_inner(x, &p, &mut findings);
        }
    }
    findings
}
