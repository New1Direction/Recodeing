//! What counts as a credential in something that is about to be sent.
//!
//! The shapes are those of [`crate::redact`], which stays as strict as it is: a transcript loses nothing
//! when a placeholder is taken out of it. A push that is refused for nothing does cost something, so two
//! things that have such a shape do not count here: a value that says itself that it is still to be
//! filled in ([`is_blank`]), and the first line of a private key without the key. What counts here and is
//! not looked for in a transcript: a private key of PGP, text in UTF-16 and UTF-32 ([`text_of`]), and the
//! shapes in [`shapes`].

use super::shapes;
use crate::redact::{is_clean_str, redact_and_tell};
use regex::{Regex, bytes};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// A line of a private key has 64 characters or more. If it was wrapped again, so many are in a few lines that
/// have nothing else, of which none is shorter than this. The first one is close to the header, or to what
/// the header has beside it ([`BESIDE_KEY`]).
const KEY_LINE_BYTES: usize = 40;
const WRAPPED_LINE_BYTES: usize = 16;
const KEY_START_BYTES: usize = 1000;
/// Lines between the header of a private key and the key. A comment can be long.
const BESIDE_KEY: [&str; 7] = [
    "Comment:",
    "Version:",
    "MessageID:",
    "Hash:",
    "Charset:",
    "Proc-Type:",
    "DEK-Info:",
];

/// How many kinds of credential are in `text`.
pub fn credentials(text: &str) -> usize {
    let mut rules = BTreeSet::new();
    find(text, &mut |rule, _| {
        rules.insert(rule);
    });
    rules.len()
}

/// Give `each` the rule and the text of everything in `text` that has the shape of a credential and does
/// not say itself that it is none.
pub(super) fn find(text: &str, each: &mut dyn FnMut(&'static str, &str)) {
    for key in pgp_keys(text) {
        each("pgp_private_key", key);
    }
    let text = without_bare_headers(text);
    let (rest, _) = redact_and_tell(&text, &mut |rule, taken| {
        if !is_blank(rule, taken) {
            each(rule, taken);
        }
    });
    // In what is left, so that nothing counts twice.
    shapes::find(&rest, each);
}

/// The private keys of PGP in `text`, each up to where it ends, or to the end of `text`.
#[expect(clippy::expect_used, reason = "a fixed literal; the tests compile it")]
fn pgp_keys(text: &str) -> impl Iterator<Item = &str> {
    static KEY: OnceLock<Regex> = OnceLock::new();
    let key = KEY.get_or_init(|| {
        let [begin, end] =
            ["BEGIN", "END"].map(|at| format!("-----{at} PGP PRIVATE KEY BLOCK-----"));
        Regex::new(&format!(r"{begin}(?:[\s\S]*?{end}|[\s\S]*)")).expect("the pattern compiles")
    });
    let keys = key.find_iter(text).map(|key| key.as_str());
    // As with the other private keys, the header alone is none.
    keys.filter(|key| has_key_line(&key["-----BEGIN PGP PRIVATE KEY BLOCK-----".len()..]))
}

/// What `bytes` have to read: the text itself, and after it what is there in UTF-16 and UTF-32, which have one
/// or three zero bytes beside each letter. Only letters of ASCII are read so, and every credential that is
/// known here has them.
#[expect(clippy::expect_used, reason = "a fixed literal; the tests compile it")]
pub fn text_of(bytes: &[u8]) -> Cow<'_, str> {
    static WIDE: OnceLock<bytes::Regex> = OnceLock::new();
    let text = String::from_utf8_lossy(bytes);
    if !bytes.contains(&0) {
        return text;
    }
    let wide = WIDE.get_or_init(|| {
        let letter = r"[\t\n\r -~]";
        let pattern = format!(
            r"(?-u)(?:{letter}\x00){{8,}}{letter}?|(?:{letter}\x00\x00\x00){{8,}}{letter}?"
        );
        bytes::Regex::new(&pattern).expect("the pattern compiles")
    });
    let mut text = text.into_owned();
    for run in wide.find_iter(bytes) {
        text.push('\n');
        let letters = run.as_bytes().iter().filter(|byte| **byte != 0);
        text.extend(letters.map(|byte| char::from(*byte)));
    }
    text.into()
}

/// Whether `taken`, which has the shape that `rule` looks for, says itself that it is no credential.
///
/// | Value | Example |
/// | --- | --- |
/// | Nothing, also as the default of a shell variable | `API_KEY=""`, `${API_KEY:-}` |
/// | Dots, also after the start of a key | `API_KEY=…`, `API_KEY=sk-ant-...` |
/// | Words in angle brackets | `API_KEY=<your key>` |
/// | `your`, words, and `key`, `token`, `secret` or `password` | `API_KEY=your-key-here` |
/// | Three or more `x` or `*` and nothing else | `API_KEY=xxxx` |
/// | A shell variable in capitals | `GH_TOKEN=$TAP_TOKEN` |
/// | A type of a text | `API_KEY: string` |
///
/// Then there are `user:password@` and `user:pass@` in an address, and the access key IDs in Amazon's own
/// examples, which end with `EXAMPLE`. Nothing else is left out: a made-up key in a test looks like a
/// real one, and so does a password such as `changeme`, which can be in use.
fn is_blank(rule: &str, taken: &str) -> bool {
    let value = match rule {
        "aws_access_key_id" => return taken.ends_with("EXAMPLE"),
        "url_credentials" => {
            let login = taken.split_once("://").map_or(taken, |(_, login)| login);
            let login = login.trim_end_matches('@');
            if ["user:password", "user:pass"].contains(&login) {
                return true;
            }
            let (user, secret) = login.split_once(':').unwrap_or(("", login));
            // A token can be the name, with anything for the password.
            if !is_clean_str(user) {
                return false;
            }
            secret
        }
        "bearer_token" => taken
            .split_once([' ', '\t'])
            .map_or(taken, |(_, token)| token),
        "env_assignment" | "json_secret_field" => {
            let value = taken
                .split_once(['=', ':'])
                .map_or(taken, |(_, value)| value);
            // In a document the mark that ends the code can follow an example, and the end of the sentence.
            let value = value.trim_matches([' ', '\t']);
            let value = match value.split_once('`') {
                Some((code, rest)) if rest.chars().all(|char| "`.,:;!?)*".contains(char)) => code,
                _ => value,
            };
            let quoted = |quote| value.strip_prefix(quote)?.strip_suffix(quote);
            quoted('"').or_else(|| quoted('\'')).unwrap_or(value)
        }
        _ => taken,
    };
    blank().is_match(value.trim_matches([' ', '\t']))
}

#[expect(clippy::expect_used, reason = "a fixed literal; the tests compile it")]
fn blank() -> &'static Regex {
    static BLANK: OnceLock<Regex> = OnceLock::new();
    BLANK.get_or_init(|| {
        let start = "(?:sk-(?:[a-z0-9]+-){0,3})?";
        let word = "(?:[a-z]+[-_ ]){0,4}";
        let blanks = [
            // An earlier rule judged what was here.
            r"\[REDACTED:[a-z_]+\]".to_owned(),
            r"-\}+".to_owned(),
            format!(r"{start}(?:\.{{3,}}|…)"),
            "<[A-Za-z][A-Za-z0-9 _.-]{0,40}>".to_owned(),
            format!("(?i:{start}your[-_ ]{word}(?:key|token|secret|password)(?:[-_ ]here)?)"),
            r"[xX]{3,}|\*{3,}".to_owned(),
            r"\$[A-Z][A-Z0-9_]*".to_owned(),
            "[Ss]tring|str".to_owned(),
        ];
        Regex::new(&format!("^(?:|{})$", blanks.join("|"))).expect("the pattern compiles")
    })
}

/// `text` without the first lines of private keys that no key follows. A program that looks for keys has
/// them, and the rest of its text would be taken for the key.
#[expect(clippy::expect_used, reason = "a fixed literal; the tests compile it")]
fn without_bare_headers(text: &str) -> Cow<'_, str> {
    static HEADER: OnceLock<Regex> = OnceLock::new();
    let header = HEADER.get_or_init(|| {
        Regex::new("-----BEGIN[A-Z ]*PRIVATE KEY-----").expect("the pattern compiles")
    });
    header.replace_all(text, |found: &regex::Captures| {
        let end = found.get(0).map_or(0, |header| header.end());
        if has_key_line(&text[end..]) {
            found[0].to_owned()
        } else {
            "-----".to_owned()
        }
    })
}

/// Whether a key is near the start of `text`: one line of it, or a few that it was wrapped to.
fn has_key_line(text: &str) -> bool {
    let is_key = |byte: &u8| byte.is_ascii_alphanumeric() || b"+/=".contains(byte);
    let (mut left, mut wrapped) = (KEY_START_BYTES, Vec::new());
    // In a text of a program the ends of its lines are written out.
    for line in text.split('\n').flat_map(|line| line.split("\\n")) {
        let line = line.trim_matches(|char: char| " \t\r'\"`+,;\\".contains(char));
        if line.is_empty() || BESIDE_KEY.iter().any(|beside| line.starts_with(beside)) {
            continue;
        }
        let start = &line.as_bytes()[..line.len().min(left)];
        let mut runs = start.split(|byte| !is_key(byte));
        if runs.any(|run| run.len() >= KEY_LINE_BYTES) {
            return true;
        }
        if start.len() < WRAPPED_LINE_BYTES || !start.iter().all(is_key) {
            wrapped.clear();
        } else {
            // All are of one length, up to the last one. A few names in a list can be that too, and are short.
            if wrapped
                .last()
                .is_some_and(|last: &&[u8]| last.len() < start.len())
            {
                wrapped.clear();
            }
            wrapped.push(start);
            let ends = wrapped.windows(2).filter(|two| two[1].len() < two[0].len());
            let bytes: usize = wrapped.iter().map(|line| line.len()).sum();
            let is_no_list = wrapped[0].len() >= 2 * WRAPPED_LINE_BYTES
                || wrapped.concat().iter().any(u8::is_ascii_digit);
            if bytes >= KEY_LINE_BYTES && ends.count() <= 1 && is_no_list {
                return true;
            }
        }
        left = left.saturating_sub(line.len() + 1);
        if left == 0 {
            return false;
        }
    }
    false
}

/// The names in a folder as Git stores it, one on each line. The ID of the folder is `id`.
pub(super) fn names(id: &str, folder: &[u8]) -> String {
    // For each entry: its mode, a space, its name, a zero, and its ID in half as many bytes as letters.
    let (mut names, mut rest) = (String::new(), folder);
    while let Some(end) = rest.iter().position(|byte| *byte == 0) {
        let entry = &rest[..end];
        let name = entry.iter().position(|byte| *byte == b' ');
        let name = name.map_or(entry, |space| &entry[space + 1..]);
        names.push_str(&String::from_utf8_lossy(name));
        names.push('\n');
        rest = rest.get(end + 1 + id.len() / 2..).unwrap_or_default();
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact::redact_string;

    fn key() -> String {
        format!("sk-ant-api03-{}", "A".repeat(48))
    }

    #[test]
    fn only_a_value_still_to_be_filled_in_is_no_credential() {
        let example = ["AKIA", "IOSFODNN7", "EXAMPLE"].concat();
        let blanks = [
            "export ANTHROPIC_API_KEY=…        # or OPENAI_API_KEY",
            "OPENAI_API_KEY=your-key-here",
            "OPENAI_API_KEY='your_openai_api_key'",
            "OPENAI_API_KEY=sk-ant-your-key-here",
            "OPENAI_API_KEY=sk-ant-api03-your-key-here",
            "OPENAI_API_KEY=YOUR_API_KEY",
            "OPENAI_API_KEY=<your-key>",
            "OPENAI_API_KEY=...",
            "`OPENAI_API_KEY=sk-ant-...`",
            "Set it (`OPENAI_API_KEY=your-key-here`).",
            "OPENAI_API_KEY=xxxxxxxx",
            "OPENAI_API_KEY=\"\"",
            "KEY=\"${OPENAI_API_KEY:-}\"",
            "GH_TOKEN=\"$HOMEBREW_TAP_TOKEN\"",
            "interface Env { OPENAI_API_KEY: string; }",
            "{\"api_key\": \"\", \"password\": \"your password here\"}",
            "postgres://user:password@localhost/app",
            "Authorization: Bearer your-access-token-here",
            &example,
        ];
        for text in blanks {
            assert_eq!(credentials(text), 0, "{text}");
            // A transcript loses it all the same.
            assert!(!redact_string(text).1.is_empty(), "{text}");
        }

        let token = format!("https://ghp_{}:xxx@example.invalid", "a1".repeat(18));
        let real = format!("OPENAI_API_KEY={}", key());
        let beside = format!("OPENAI_API_KEY=your-key-here {}", key());
        let id = ["AKIA", "IOSFODNN7", "EXAMPLF"].concat();
        for text in [
            "OPENAI_API_KEY=your-key-here-9f3b2c",
            "OPENAI_API_KEY=yourkey4711",
            "DB_PASSWORD=your-dog-rex",
            "DB_PASSWORD=changeme",
            "DB_PASSWORD=hunter2...",
            "DB_PASSWORD=...hunter2",
            "DB_PASSWORD=<hunter2",
            "DB_PASSWORD=xxhunter2",
            "DB_PASSWORD=xx",
            "DB_PASSWORD=$hunter2",
            "DB_PASSWORD=$A$hunter2",
            "DB_PASSWORD=${DB_PASSWORD:-hunter2}",
            "DB_PASSWORD=strings",
            "{\"password\": \"hunter2\"}",
            "postgres://user:password1@localhost/app",
            "postgres://admin:password@localhost/app",
            "Authorization: Bearer your-access-token-9f3b2c",
            &token,
            &real,
            &beside,
            &id,
        ] {
            assert_eq!(credentials(text), 1, "{text}");
        }
    }

    #[test]
    fn the_header_of_a_private_key_is_one_only_with_the_key_and_hides_nothing() {
        let header = format!("-----BEGIN {}PRIVATE KEY-----", "RSA ");
        let line = "MIIEowIBAAKCAQEA".repeat(4);
        let search = format!("if (text.includes('{header}')) stop(");
        assert_eq!(credentials(&format!("{search});")), 0);
        assert_eq!(credentials(&format!("{search}'{}');", key())), 1);
        assert_eq!(credentials(&format!("{header}\n{line}\n")), 1);
        assert_eq!(
            credentials(&format!("\"{header}\\n\" +\n  \"{line}\\n\"")),
            1
        );
        let encrypted = "Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\n";
        assert_eq!(credentials(&format!("{header}\n{encrypted}{line}\n")), 1);
    }

    #[test]
    fn a_private_key_of_pgp_is_one_and_its_header_alone_is_not() {
        let header = "-----BEGIN PGP PRIVATE KEY BLOCK-----";
        let key = format!("{header}\n\n{}\n=abcd\n", "lQOYBF".repeat(11));
        assert_eq!(credentials(&key), 1);
        assert_eq!(
            credentials(&format!("{key}{}", header.replace("BEGIN", "END"))),
            1
        );
        assert_eq!(
            credentials(&format!("if (text.includes('{header}')) stop();")),
            0
        );
        let public = key.replace("PRIVATE", "PUBLIC");
        assert_eq!(credentials(&public), 0);
    }

    #[test]
    fn text_in_utf_16_is_read_and_what_is_beside_it_too() {
        let line = format!("password=\u{fc}\r\nAPI_TOKEN={}\r\n", key());
        let little: Vec<u8> = line.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let big: Vec<u8> = line.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for wide in [&little, &big] {
            let marked = [&[0xff, 0xfe][..], wide].concat();
            // As in a program, among other bytes and one byte further.
            let inside = [&b"\x7fELF\0\0\0\x01"[..], wide, b"\0\0\x02"].concat();
            for bytes in [wide.clone(), marked, inside] {
                assert!(credentials(&text_of(&bytes)) > 0, "{bytes:?}");
            }
        }
        assert_eq!(text_of(b"a\0b\0\0c"), "a\0b\0\0c");
        let narrow = [b"\0\0", key().as_bytes()].concat();
        assert_eq!(credentials(&text_of(&narrow)), 1);
    }

    #[test]
    fn a_folder_is_read_as_the_names_in_it() {
        for id in ["ab".repeat(20), "ab".repeat(32)] {
            let mut folder = b"100644 a b.txt\0".to_vec();
            folder.extend(vec![0; id.len() / 2]);
            folder.extend(b"40000 src\0");
            folder.extend(vec![b' '; id.len() / 2]);
            assert_eq!(names(&id, &folder), "a b.txt\nsrc\n");
        }
    }
}
