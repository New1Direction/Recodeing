//! Shapes of credentials that only a look at what goes out knows.
//!
//! [`crate::redact`] does not know them on purpose. Its rules also decide whether a saved conversation may be
//! sent again, so with a new rule there, one that has such a text from before could never go on. Solo has a
//! copy of those rules too.
//!
//! | What | Example |
//! | --- | --- |
//! | A password without a user, in an address | `redis://:PASSWORD@host` |
//! | A password with `/`, `[` or `]` in it, in an address | `postgres://app:PASS/WORD@host` |
//! | A token in place of the user, in an address | `https://TOKEN@host` |
//! | A private key of PuTTY | `Private-Lines: 1` and the key |
//!
//! # Limits
//!
//! - A token in place of the user counts from 20 characters on, and if it looks as if a machine made it: no
//!   part of an ordinary name changes that often between digits, small and capital letters. One of letters
//!   alone is not found, and neither is the public key of a Sentry address, which is no secret.
//! - What comes after the `:` in `https://host:8443/a@b` is a port and no password. So a password is not found
//!   that has a `/` and only digits before it, or that ends with one.

use regex::{Captures, Regex};
use std::borrow::Cow;
use std::ops::Range;
use std::sync::OnceLock;

const LOGIN: &str = "url_credentials";
const PUTTY: &str = "putty_private_key";
/// A shorter name in place of a login is one that a person chose.
const MIN_TOKEN_CHARS: usize = 20;
/// Such a token has a part without `-` and `_` that is this long.
const MIN_PART_CHARS: usize = 16;

/// Give `each` the rule and the text of everything in `text` that has one of these shapes.
pub(super) fn find(text: &str, each: &mut dyn FnMut(&'static str, &str)) {
    spans(text, &mut |rule, taken, _| each(rule, &text[taken]));
}

/// Give `each` the rule of everything in `text` that has one of these shapes, where it is, and where the secret in
/// it is.
pub(crate) fn spans(text: &str, each: &mut dyn FnMut(&'static str, Range<usize>, Range<usize>)) {
    for key in putty_key().find_iter(text) {
        each(PUTTY, key.range(), key.range());
    }
    for address in address().captures_iter(text) {
        if let (Some(scheme), Some(host)) = (address.name("scheme"), address.name("host"))
            && is_login(&address)
        {
            // Without what comes after the `@`: that can change while the login stays.
            let login = scheme.end()..host.start() - 1;
            each(LOGIN, scheme.start()..host.start(), login);
        }
    }
}

/// `text` without the logins in its addresses that have one of these shapes.
pub(super) fn without_logins(text: &str) -> Cow<'_, str> {
    address().replace_all(text, |address: &Captures| {
        if is_login(address) {
            address["scheme"].to_owned() + &address["host"]
        } else {
            address[0].to_owned()
        }
    })
}

/// From the first line of a key to the end of its private part. In a text of a program the lines can be
/// joined with `\n`.
#[expect(clippy::expect_used, reason = "a fixed literal; the tests compile it")]
fn putty_key() -> &'static Regex {
    static KEY: OnceLock<Regex> = OnceLock::new();
    KEY.get_or_init(|| {
        let end = r"(?:\r?\n|(?:\\r)?\\n)";
        let first = r"PuTTY-User-Key-File-[0-9]+: *[a-z0-9@.-]+";
        // The lines before the private part have a name each, or are the public one.
        let lines = format!(r"(?:{end}[^\r\n\\]*)*?");
        let private = format!(r"{end}Private-Lines: *[0-9]+(?:{end}[A-Za-z0-9+/=]{{16,}})+");
        Regex::new(&format!("{first}{lines}{private}")).expect("the pattern compiles")
    })
}

/// An address with something before the `@`, which may be a login. The quotes keep it within one text of a
/// program.
#[expect(clippy::expect_used, reason = "a fixed literal; the tests compile it")]
fn address() -> &'static Regex {
    static ADDRESS: OnceLock<Regex> = OnceLock::new();
    ADDRESS.get_or_init(|| {
        let scheme = r"(?<scheme>[A-Za-z][A-Za-z0-9+.\-]*://)";
        let user = r#"(?<user>[^ \t\r\n/:@\[\]'"`<>]*)"#;
        let password = r#"(?::(?<password>[^ \t\r\n@'"`<>]*))?"#;
        let host = r"(?<host>[A-Za-z0-9$%{\[][A-Za-z0-9.\-]*)";
        let path = "(?<path>(?::[0-9]+)?/[A-Za-z0-9/_-]*)?";
        Regex::new(&format!("{scheme}{user}{password}@{host}{path}")).expect("the pattern compiles")
    })
}

fn is_login(address: &Captures) -> bool {
    let part = |name: &str| address.name(name).map_or("", |part| part.as_str());
    let (user, password) = (part("user"), part("password"));
    if password.is_empty() {
        return is_token(user) && !is_sentry(user, part("path"));
    }
    if !user.is_empty() && !password.contains(['/', '[', ']']) {
        // `crate::redact` knows this one.
        return false;
    }
    let first = password.split('/').next().unwrap_or_default();
    let is_port = first.is_empty() || first.bytes().all(|byte| byte.is_ascii_digit());
    let is_path = password.contains('/') && (is_port || password.ends_with('/'));
    !is_path && !names_a_place(first)
}

/// Whether something else is to stand here: a variable of a shell or a template, or the name of one.
fn names_a_place(password: &str) -> bool {
    if password.starts_with(['{', '%', '[', '#']) || password.starts_with("${") {
        return true;
    }
    let name = password.strip_prefix('$').unwrap_or(password);
    let is_name = name
        .bytes()
        .all(|byte| byte.is_ascii_alphabetic() || byte == b'_');
    let small = name.to_ascii_lowercase();
    let says_what = ["pass", "secret", "token", "key", "port", "pwd"];
    let is_blank = small.bytes().all(|byte| b"x*.".contains(&byte));
    is_blank || (is_name && says_what.iter().any(|what| small.contains(what)))
}

/// Whether a machine made up `name`, and not a person.
fn is_token(name: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_".contains(&byte);
    if name.len() < MIN_TOKEN_CHARS || !name.bytes().all(is_plain) {
        return false;
    }
    let parts: Vec<_> = name.split(['-', '_']).collect();
    let is_hex = |part: &&str| part.bytes().all(|byte| byte.is_ascii_hexdigit());
    if is_hex(&name) && [32, 40, 64].contains(&name.len()) {
        return true;
    }
    let lengths: Vec<_> = parts
        .iter()
        .filter(|part| is_hex(part))
        .map(|part| part.len())
        .collect();
    lengths == [8, 4, 4, 4, 12] || parts.iter().any(|part| is_made_up(part.as_bytes()))
}

fn is_made_up(part: &[u8]) -> bool {
    let kind = |byte: &u8| (byte.is_ascii_digit(), byte.is_ascii_uppercase());
    let changes = part.windows(2).filter(|two| kind(&two[0]) != kind(&two[1]));
    let numbers = part.split(|byte| !byte.is_ascii_digit());
    let numbers = numbers.filter(|number| !number.is_empty()).count();
    // Of 16 random letters and digits, 9 are followed by one of another kind, and 6 if there are no capitals.
    part.len() >= MIN_PART_CHARS && numbers >= 2 && changes.count() * 5 >= part.len()
}

/// The address that a program sends its errors to: a key that everyone may have, and the number of a project.
fn is_sentry(user: &str, path: &str) -> bool {
    let project = path.rsplit('/').next().unwrap_or_default();
    user.len() == 32
        && user.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !project.is_empty()
        && project.bytes().all(|byte| byte.is_ascii_digit())
}
