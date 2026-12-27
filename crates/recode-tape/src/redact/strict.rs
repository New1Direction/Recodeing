//! The strict look: for text that is made to be shown to others or searched, and is no part of a conversation.
//!
//! [`super::redact`] also decides whether a saved conversation may be sent again, so it takes only what is certain:
//! with a new rule there, a conversation that has such a text from before could never go on. A copy that is made for
//! a card, a pull request or a search index has nothing to lose, so here everything counts that [`super::redact`]
//! takes, and also:
//!
//! | What | Marker | Example |
//! | --- | --- | --- |
//! | A key that is shorter than the real ones, or joined to a word | that of the full key | `sk-ant-` and 8 characters |
//! | A key of Stripe, GitLab, npm, Hugging Face or Supabase | `service_token` | `glpat-`, `npm_`, `hf_`, `sk_live_` |
//! | A value beside a name such as `password`, in any letter case | `named_secret` | `password=hunter2`, `apiKey: 'x'` |
//! | A short token after `Bearer` | `bearer_token` | `Bearer abc123` |
//! | A block between `-----BEGIN` and `-----END`, a certificate too | `pem_block` | |
//! | A login in an address that only [`crate::outgoing`] knows | `url_credentials` | `redis://:PASSWORD@host` |
//! | A private key of PuTTY | `putty_private_key` | |
//!
//! Each rule looks at the text as it was given, and what any of them finds is taken. So no rule can hide from
//! another one the name that a secret stands beside.
//!
//! The shared cases of this are `strict_cases` in `tests/recode-redact-v1.json`. Solo makes no such copies and has no
//! part of it.
//!
//! # Limits
//!
//! - Too much can be taken: `token=self.token` in a program loses its value, and so does a certificate.
//! - A value that is not quoted and has a blank before it counts only if it has a digit and is no expression, or if it
//!   is all that follows `password =` in its line. So `password: swordfish` and `token = abcdefgh` stay.
//! - Letters that are joined to the closing quote of a value stay: they are no part of it.
//! - Keys of other services are found only beside a name such as `token`.

use super::{Line, MAX_PASSES, is_reference, marker, marker_re, redact_string, rule_set, rules};
use crate::outgoing::shapes;
use regex::{Captures, Regex};
use std::ops::Range;
use std::sync::OnceLock;

/// A shorter value beside a name is a word such as `true` or `none`.
const MIN_VALUE_BYTES: usize = 6;
/// No name that a secret stands beside is longer, with the quotes around it.
const NAME_BYTES: usize = 24;

/// A secret, and the rule that found it.
type Span = (Range<usize>, &'static str);

/// `text` without anything that has the shape of a secret.
pub fn redact_strict(text: &str) -> String {
    redact_strict_and(text, &[])
}

/// [`redact_strict`], which also takes every whole match of `more`: rules that only the caller needs, each with the
/// name for its marker.
pub fn redact_strict_and(text: &str, more: &[(&'static str, &Regex)]) -> String {
    let mut now = text.to_owned();
    for _ in 0..MAX_PASSES {
        let mut spans = own_spans(&now);
        for (id, pattern) in more {
            search(&now, pattern, |found| {
                let whole = found.get(0)?.range();
                spans.push((whole.clone(), id));
                Some(whole.end)
            });
        }
        let next = redact_string(&without(&now, spans)).0;
        if next == now {
            break;
        }
        now = next;
    }
    now
}

/// `text` with one marker for all spans that lie over each other, that of the longest.
fn without(text: &str, mut spans: Vec<Span>) -> String {
    spans.retain(|(span, _)| !is_done(&text[span.clone()]));
    spans.sort_by_key(|(span, _)| (span.start, span.end));
    let (mut out, mut kept) = (String::with_capacity(text.len()), 0);
    let mut spans = spans.into_iter().peekable();
    while let Some((mut all, mut rule)) = spans.next() {
        let mut longest = all.len();
        while let Some((span, other)) = spans.next_if(|(span, _)| span.start < all.end) {
            if span.len() > longest {
                (longest, rule) = (span.len(), other);
            }
            all.end = all.end.max(span.end);
        }
        out.push_str(&text[kept..all.start]);
        out.push_str(&marker(rule));
        kept = all.end;
    }
    out.push_str(&text[kept..]);
    out
}

/// Whether a marker is all of `value`.
fn is_done(value: &str) -> bool {
    marker_re().is_match(value)
}

fn own_spans(text: &str) -> Vec<Span> {
    let mut spans = plain_spans(text);
    let blocks = pem_block().find_iter(text);
    spans.extend(blocks.map(|block| (block.range(), "pem_block")));
    shapes::spans(text, &mut |rule, _, secret| spans.push((secret, rule)));
    let mut add = |pattern, id, secret: &mut dyn FnMut(&Captures) -> Option<Range<usize>>| {
        search(text, pattern, |found| {
            let secret = secret(found)?;
            spans.push((secret.clone(), id));
            Some(secret.end)
        });
    };
    for key in keys() {
        add(&key.pattern, key.id, &mut |found| {
            let whole = found.get(0)?;
            (!key.begins_word || begins_word(text, whole.start())).then(|| whole.range())
        });
    }
    for pattern in bearer() {
        add(pattern, "bearer_token", &mut if_long);
    }
    add(joined(), "named_secret", &mut if_long);
    let mut words = Words::of(text);
    add(named(), "named_secret", &mut |found| {
        after_name(&mut words, found)
    });
    spans
}

/// Give `each` every match of `pattern`, which says where the secret in it ends, if it has one. The search goes on
/// inside of a match, because its value can end with the name that the next secret stands beside, and because a
/// harmless one can hide where a secret begins.
fn search(text: &str, pattern: &Regex, mut each: impl FnMut(&Captures) -> Option<usize>) {
    let mut from = 0;
    while let Some(found) = pattern.captures_at(text, from) {
        let start = found.get(0).map_or(from, |whole| whole.start());
        from = found.name("value").map_or(start + 1, |value| value.start());
        if let Some(end) = each(&found) {
            from = from.max(end.saturating_sub(NAME_BYTES));
        }
        while !text.is_char_boundary(from) {
            from += 1;
        }
    }
}

/// What [`super::redact`] takes, without the names, quotes and signs that it writes again.
fn plain_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    for index in rule_set().matches(text) {
        let rule = &rules()[index];
        let mut line = Line::of(text);
        for found in rule.regex().captures_iter(text) {
            let Some(whole) = found.get(0).filter(|_| !(rule.harmless)(&found, &mut line)) else {
                continue;
            };
            let named = found.iter().skip(1).flatten().last();
            let start = named.map_or(whole.start(), |named| named.end());
            let secret = match rule.id {
                "json_secret_field" => start + 1..whole.end() - 1,
                "url_credentials" => start..whole.end() - 1,
                _ => start..whole.end(),
            };
            if !secret.is_empty() {
                spans.push((secret, rule.id));
            }
        }
    }
    spans
}

struct Key {
    id: &'static str,
    pattern: Regex,
    /// Whether no letter or digit may stand before it. The others are too long to be a part of something else.
    begins_word: bool,
}

#[expect(
    clippy::expect_used,
    reason = "fixed literals; the shared cases compile every one"
)]
fn keys() -> &'static [Key] {
    static KEYS: OnceLock<Vec<Key>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let key = |id, begins_word, pattern: &str| Key {
            id,
            pattern: Regex::new(pattern).expect("the pattern compiles"),
            begins_word,
        };
        let any = "[A-Za-z0-9_-]";
        let openai = [
            format!("sk-(?:ant-|proj-|or-v1-){any}{{8,}}"),
            format!("sk-[A-Za-z0-9]{{20,}}{any}*"),
            format!("sk-{any}{{14,}}"),
        ];
        let amazon = [
            format!("(?:AKIA|ASIA)[0-9A-Z]{{16}}{any}*"),
            format!("(?:AKIA|ASIA){any}{{16,}}"),
        ];
        let services = [
            "(?:[rs]k_(?:live|test)|whsec)_[A-Za-z0-9]{16,}".to_owned(),
            "(?:hf|npm)_[A-Za-z0-9]{20,}".to_owned(),
            format!("(?:glpat-|sb_secret_){any}{{16,}}"),
        ];
        vec![
            key("provider_api_key", false, &openai[0]),
            key("provider_api_key", false, &openai[1]),
            key("provider_api_key", true, &openai[2]),
            key(
                "github_token",
                false,
                &format!("(?:gh[pousr]|github_pat)_{any}{{12,}}"),
            ),
            key("slack_token", false, &format!("xox[abposr]-{any}{{10,}}")),
            key("aws_access_key_id", false, &amazon[0]),
            key("aws_access_key_id", true, &amazon[1]),
            key("google_api_key", true, &format!("AIza{any}{{20,}}")),
            key(
                "jwt",
                false,
                &format!(r"eyJ{any}{{8,}}(?:\.{any}{{8,}}){{2}}"),
            ),
            key("service_token", true, &services.join("|")),
        ]
    })
}

fn begins_word(text: &str, start: usize) -> bool {
    start == 0 || !text.as_bytes()[start - 1].is_ascii_alphanumeric()
}

/// What ends a value without quotes in a command, a program or an address.
const ENDS: &str = " \t\r\n\"',;)}";
const NAMES: &str =
    "(?:access|api|private|secret)[_-]?key|authorization|passphrase|password|passwd|secret|token";

#[expect(
    clippy::expect_used,
    reason = "fixed literals; the shared cases compile every one"
)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern compiles")
}

fn pem_block() -> &'static Regex {
    static BLOCK: OnceLock<Regex> = OnceLock::new();
    // With what follows in the last line: in a text of a program the next line of a key can be there.
    BLOCK.get_or_init(|| compile(r"-----BEGIN [\s\S]*?(?:-----END [^\n]*|\z)"))
}

/// A token after its scheme. In small letters a shorter word is prose.
fn bearer() -> &'static [Regex; 2] {
    static BEARER: OnceLock<[Regex; 2]> = OnceLock::new();
    BEARER.get_or_init(|| {
        let token = "[A-Za-z0-9._/+-]{12,}";
        [
            compile(&format!("Bearer (?<value>[^{ENDS}]+)")),
            compile(&format!(r"(?i:bearer)\s+(?<value>{token}[^{ENDS}]*)")),
        ]
    })
}

/// `NAME=VALUE` as in a command, an address or a file of settings.
fn joined() -> &'static Regex {
    static JOINED: OnceLock<Regex> = OnceLock::new();
    JOINED.get_or_init(|| compile(&format!("(?i)(?:{NAMES})=(?<value>[^{ENDS}]+)")))
}

fn if_long(found: &Captures) -> Option<Range<usize>> {
    let value = found.name("value")?;
    (value.len() >= MIN_VALUE_BYTES).then(|| value.range())
}

/// A name that a secret has, what sets it, and the value in its quotes or the first letter of one without. In a text
/// inside of another one there is a `\` before each quote.
fn named() -> &'static Regex {
    static NAMED: OnceLock<Regex> = OnceLock::new();
    NAMED.get_or_init(|| {
        let set = r#"\\*["']?\s*(?:(?:=>|:=|={1,3})\s+|[:=]\s*)"#;
        let login = r#"\\*["']?(?:basic|bearer|digest|token|apikey)[ \t]+"#;
        let sure = format!("(?<sure>authorization{set}{login}|x[_-]api[_-]key{set})");
        let quoted =
            r#"\\"(?<a>[^"\n]+)\\"|"(?<b>(?:[^"\\\n]|\\.)+)"|'(?<c>[^'\n]+)'|`(?<d>[^`\n]+)`"#;
        let plain = format!("(?<open>[\"'`])?[^{ENDS}]");
        compile(&format!(
            "(?i)(?:{sure}|(?<name>{NAMES})(?<set>{set}))(?<value>{quoted}|{plain})"
        ))
    })
}

fn after_name(words: &mut Words, found: &Captures) -> Option<Range<usize>> {
    let quoted = ["a", "b", "c", "d"].iter();
    if let Some(inside) = quoted.filter_map(|name| found.name(name)).next() {
        if is_reference(inside.as_str()) {
            return None;
        }
        // In a header a quote is a character like any other, so what is joined to it belongs to the value.
        let closed = found
            .name("sure")
            .and(found.name("value"))
            .map(|value| value.end());
        let joined = closed.filter(|closed| words.at(*closed).end > *closed);
        let end = joined.map_or(inside.end(), |closed| words.at(closed).end);
        return Some(inside.start()..end);
    }
    // A quote that does not end in this line was cut off.
    let open = found.name("open");
    let start = open.map_or_else(
        || found.name("value").map(|value| value.start()),
        |open| Some(open.end()),
    )?;
    let word = words.at(start);
    let counts = word.end - start >= MIN_VALUE_BYTES
        && (open.or_else(|| found.name("sure")).is_some()
            || word.is_secret(start, &found["name"], &found["set"]));
    counts.then_some(start..word.end)
}

/// The words of a text, each up to one of [`ENDS`]. What is in one is looked up once, however many names it has.
struct Words<'t> {
    text: &'t str,
    known: Word,
}

#[derive(Clone, Copy)]
struct Word {
    start: usize,
    end: usize,
    /// Where its last digit is, and its last sign that only a program has.
    digit: Option<usize>,
    code: Option<usize>,
    /// Whether it begins with a sign of a program, and whether its line ends with it.
    begins_code: bool,
    is_last: bool,
}

impl<'t> Words<'t> {
    fn of(text: &'t str) -> Self {
        let known = Word {
            start: 0,
            end: 0,
            digit: None,
            code: None,
            begins_code: false,
            is_last: false,
        };
        Self { text, known }
    }

    /// The word that has the byte `start`, from there on.
    fn at(&mut self, start: usize) -> Word {
        let bytes = self.text.as_bytes();
        if !(self.known.start..self.known.end).contains(&start) {
            let word = &bytes[start..];
            let length = word.iter().position(|byte| ENDS.as_bytes().contains(byte));
            let word = &word[..length.unwrap_or(word.len())];
            let end = start + word.len();
            let is_code =
                |at: &usize| b"(<[{".contains(&word[*at]) || word[*at..].starts_with(b"::");
            self.known = Word {
                start,
                end,
                digit: word
                    .iter()
                    .rposition(u8::is_ascii_digit)
                    .map(|at| start + at),
                code: (0..word.len()).rev().find(is_code).map(|at| start + at),
                begins_code: false,
                is_last: bytes.get(end).is_none_or(|next| b"\r\n".contains(next)),
            };
        }
        let begins_code = bytes.get(start).is_some_and(|first| b"&*:".contains(first));
        Word {
            start,
            begins_code,
            ..self.known
        }
    }
}

impl Word {
    /// Whether this is a secret and no part of a program, when it stands without quotes after `name` and what `set`s
    /// it.
    fn is_secret(&self, start: usize, name: &str, set: &str) -> bool {
        if self.begins_code || self.code >= Some(start) {
            return false;
        }
        let is_password = name.to_ascii_lowercase().starts_with("pass");
        self.digit >= Some(start) || (set.contains('=') && is_password && self.is_last)
    }
}
