//! Incremental secret redaction for streamed model text and thinking deltas.
//!
//! Ensures credentials split across multiple SSE delta chunks are never emitted unredacted, while
//! flushing safe leading text immediately so streaming remains responsive.

use recode_tape::redact::{may_name_a_place, redact_string};

const ENV_KEYWORDS: &[&str] = &[
    "API_KEY",
    "APIKEY",
    "SECRET_KEY",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "TOKEN",
    "PRIVATE_KEY",
    "ACCESS_KEY",
];

const JSON_SECRET_NEEDLES: &[&str] = &[
    "\"password\"",
    "\"passwd\"",
    "\"passphrase\"",
    "\"secret\"",
    "\"client_secret\"",
    "\"api_key\"",
    "\"apikey\"",
    "\"access_token\"",
    "\"refresh_token\"",
    "\"auth_token\"",
    "\"id_token\"",
    "\"token\"",
    "\"private_key\"",
    "\"authorization\"",
];

const TOKEN_PREFIXES: &[&str] = &[
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxo-",
    "xoxs-",
    "xoxr-",
    "AKIA",
    "ASIA",
    "AIza",
    "eyJ",
];

const MAX_TAIL_BYTES: usize = 64;

/// Stateful incremental redactor for one streamed text or thinking block.
#[derive(Debug, Default)]
pub(crate) struct StreamRedactor {
    /// Already-emitted bytes on the current line (up to `MAX_TAIL_BYTES`), used as read-only
    /// context when redacting `KEYWORD=`, `Bearer `, `scheme://`, or `"secret_key": ` prefixes.
    emitted_tail: String,
    buf: String,
    had_redaction: bool,
}

impl StreamRedactor {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Append `delta` and return any safe, redacted prefix ready to emit immediately.
    pub(crate) fn push(&mut self, delta: &str) -> String {
        if delta.is_empty() {
            return String::new();
        }
        self.buf.push_str(delta);
        let hold = hold_start(&self.emitted_tail, &self.buf);
        if hold == 0 {
            return String::new();
        }
        let prefix = self.buf[..hold].to_string();
        self.buf.drain(..hold);
        self.redact_with_context(&prefix)
    }

    /// Flush and redact any remaining buffered text at block/stream completion.
    pub(crate) fn finish(&mut self) -> String {
        if self.buf.is_empty() {
            return String::new();
        }
        let rest = std::mem::take(&mut self.buf);
        self.redact_with_context(&rest)
    }

    fn redact_with_context(&mut self, piece: &str) -> String {
        let context_len = self.emitted_tail.len();
        let mut combined = String::with_capacity(context_len + piece.len());
        combined.push_str(&self.emitted_tail);
        combined.push_str(piece);

        let (redacted_all, findings) = redact_string(&combined);
        let out =
            if redacted_all.len() >= context_len && redacted_all.starts_with(&self.emitted_tail) {
                if !findings.is_empty() {
                    self.had_redaction = true;
                }
                redacted_all[context_len..].to_string()
            } else {
                // Defensive fallback if an unexpected rule altered context.
                let (redacted_piece, piece_findings) = redact_string(piece);
                if !piece_findings.is_empty() || !findings.is_empty() {
                    self.had_redaction = true;
                }
                redacted_piece
            };

        self.update_tail(&out);
        out
    }

    fn update_tail(&mut self, emitted: &str) {
        if let Some(nl) = emitted.rfind('\n') {
            self.emitted_tail.clear();
            self.emitted_tail.push_str(&emitted[nl + 1..]);
        } else {
            self.emitted_tail.push_str(emitted);
        }
        if self.emitted_tail.len() > MAX_TAIL_BYTES {
            let mut start = self.emitted_tail.len() - MAX_TAIL_BYTES;
            while start < self.emitted_tail.len() && !self.emitted_tail.is_char_boundary(start) {
                start += 1;
            }
            self.emitted_tail.drain(..start);
        }
    }
}

/// Returns the byte index in `buf` before which all bytes are guaranteed not to participate in any
/// still-incomplete or extendable `recode-redact@v1` secret match.
fn hold_start(emitted_tail: &str, buf: &str) -> usize {
    let mut combined = String::with_capacity(emitted_tail.len() + buf.len());
    combined.push_str(emitted_tail);
    combined.push_str(buf);
    let offset = emitted_tail.len();

    let mut safe_combined = combined.len();

    // 1. Private key PEM block (`-----BEGIN...PRIVATE KEY-----` can span lines).
    if let Some(begin) = combined.rfind("-----BEGIN") {
        let tail = &combined[begin..];
        let closed = tail
            .find("-----END")
            .is_some_and(|end_pos| tail[end_pos..].contains("PRIVATE KEY-----"));
        if !closed {
            safe_combined = safe_combined.min(begin);
        }
    } else if let Some(dash) = trailing_prefix_of(&combined, "-----BEGIN") {
        safe_combined = safe_combined.min(dash);
    }

    let line_start = combined.rfind('\n').map_or(0, |idx| idx + 1);
    let line = &combined[line_start..];

    // 2. Token prefixes and active token bodies (`sk-`, `ghp_`, `xox*-`, `AKIA`, `ASIA`, `AIza`, `eyJ`).
    let token_start = trailing_token_start(line);
    let token = &line[token_start..];
    if !token.is_empty() && could_start_or_continue_token(token) {
        safe_combined = safe_combined.min(line_start + token_start);
    }

    // 3. Active Bearer token value (`Bearer <token>` — hold only the token value after whitespace).
    if let Some(val_idx) = find_active_bearer_value(line) {
        safe_combined = safe_combined.min(line_start + val_idx);
    }

    // 4. Active URL credentials (`scheme://<user:pass>` — hold from after `://`).
    if let Some(cred_idx) = find_active_url_creds_value(line) {
        safe_combined = safe_combined.min(line_start + cred_idx);
    }

    // 5. Active Env assignment value (`KEY=<value>` — hold only the value after `=`/`:`).
    if let Some(val_idx) = find_active_env_value(line) {
        safe_combined = safe_combined.min(line_start + val_idx);
    }

    // 6. Active JSON secret field value (`"api_key": "<value>` — hold from opening `"` of value).
    if let Some(val_idx) = find_active_json_value(line) {
        safe_combined = safe_combined.min(line_start + val_idx);
    }

    let mut safe = safe_combined.saturating_sub(offset);
    while safe > 0 && !buf.is_char_boundary(safe) {
        safe -= 1;
    }
    safe
}

fn is_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn trailing_token_start(line: &str) -> usize {
    let bytes = line.as_bytes();
    let mut i = bytes.len();
    while i > 0 && is_token_char(bytes[i - 1]) {
        i -= 1;
    }
    while i < bytes.len() && (bytes[i] == b'.' || bytes[i] == b'-') {
        i += 1;
    }
    i
}

fn could_start_or_continue_token(token: &str) -> bool {
    TOKEN_PREFIXES
        .iter()
        .any(|prefix| token.starts_with(prefix) || prefix.starts_with(token))
}

fn trailing_prefix_of(text: &str, target: &str) -> Option<usize> {
    let max = text.len().min(target.len().saturating_sub(1));
    (1..=max)
        .rev()
        .find(|&len| {
            text.is_char_boundary(text.len() - len) && target.starts_with(&text[text.len() - len..])
        })
        .map(|len| text.len() - len)
}

fn find_active_bearer_value(line: &str) -> Option<usize> {
    let lower = line.to_ascii_lowercase();
    let mut search_from = 0;
    let mut earliest = None;
    while let Some(rel) = lower[search_from..].find("bearer") {
        let idx = search_from + rel;
        search_from = idx + 6;
        if idx > 0 && is_word_char(line.as_bytes()[idx - 1]) {
            continue;
        }
        let after = &line.as_bytes()[idx + 6..];
        let mut pos = 0;
        while pos < after.len() && matches!(after[pos], b' ' | b'\t') {
            pos += 1;
        }
        if pos == 0 {
            continue;
        }
        let rest = &after[pos..];
        if !rest.is_empty()
            && rest.iter().all(|&b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'-' | b'=')
            })
        {
            let val_start = idx + 6 + pos;
            earliest = Some(earliest.map_or(val_start, |cur: usize| cur.min(val_start)));
        }
    }
    earliest
}

fn find_active_url_creds_value(line: &str) -> Option<usize> {
    let scheme_pos = line.rfind("://")?;
    let after = &line[scheme_pos + 3..];
    if after.is_empty() || after.contains([' ', '\t', '\r', '@']) {
        return None;
    }
    let bytes = line.as_bytes();
    let mut start = scheme_pos;
    while start > 0
        && (bytes[start - 1].is_ascii_alphanumeric()
            || matches!(bytes[start - 1], b'+' | b'.' | b'-'))
    {
        start -= 1;
    }
    if start < scheme_pos && bytes[start].is_ascii_alphabetic() {
        Some(scheme_pos + 3)
    } else {
        None
    }
}

fn find_active_env_value(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    for kw in ENV_KEYWORDS {
        let mut search = 0;
        while let Some(rel) = line[search..].find(kw) {
            let kw_idx = search + rel;
            search = kw_idx + kw.len();
            let mut start = kw_idx;
            while start > 0
                && (bytes[start - 1].is_ascii_uppercase()
                    || bytes[start - 1].is_ascii_digit()
                    || bytes[start - 1] == b'_')
            {
                start -= 1;
            }
            if !bytes[start].is_ascii_uppercase() {
                continue;
            }
            if start > 0 && is_word_char(bytes[start - 1]) {
                continue;
            }
            let after_kw = &bytes[kw_idx + kw.len()..];
            let mut pos = 0;
            while pos < after_kw.len() && matches!(after_kw[pos], b' ' | b'\t') {
                pos += 1;
            }
            if pos == after_kw.len() || !matches!(after_kw[pos], b'=' | b':') {
                continue;
            }
            pos += 1;
            while pos < after_kw.len() && matches!(after_kw[pos], b' ' | b'\t') {
                pos += 1;
            }
            let val_start = kw_idx + kw.len() + pos;
            if pos == after_kw.len() {
                continue;
            }
            let val = &after_kw[pos..];
            // What follows a reference decides whether it is one: a default beside it is a secret.
            if may_name_a_place(&line[val_start..]) && !val.iter().any(|b| matches!(b, b',' | b';'))
            {
                return Some(val_start);
            }
            if val[0] == b'"' || val[0] == b'\'' {
                let quote = val[0];
                if !val[1..].contains(&quote) {
                    return Some(val_start);
                }
            } else if !val
                .iter()
                .any(|&b| matches!(b, b' ' | b'\t' | b'\r' | b'"' | b'\'' | b',' | b';' | b'&'))
            {
                return Some(val_start);
            }
        }
    }
    None
}

fn find_active_json_value(line: &str) -> Option<usize> {
    for needle in JSON_SECRET_NEEDLES {
        let mut search = 0;
        while let Some(rel) = line[search..].find(needle) {
            let key_idx = search + rel;
            search = key_idx + needle.len();
            let after = &line.as_bytes()[key_idx + needle.len()..];
            let mut pos = 0;
            while pos < after.len() && matches!(after[pos], b' ' | b'\t') {
                pos += 1;
            }
            if pos == after.len() || after[pos] != b':' {
                continue;
            }
            pos += 1;
            while pos < after.len() && matches!(after[pos], b' ' | b'\t') {
                pos += 1;
            }
            if pos == after.len() || after[pos] != b'"' {
                continue;
            }
            let quote_start = key_idx + needle.len() + pos;
            let mut i = pos + 1;
            let mut escaped = false;
            let mut closed = false;
            while i < after.len() {
                if escaped {
                    escaped = false;
                } else if after[i] == b'\\' {
                    escaped = true;
                } else if after[i] == b'"' {
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Some(quote_start);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_text_and_pty_token_flush_immediately() {
        let mut redactor = StreamRedactor::new();
        assert_eq!(redactor.push("STREAM_PART_1 "), "STREAM_PART_1 ");
        assert_eq!(redactor.push("FIRST_PTY_TOKEN "), "FIRST_PTY_TOKEN ");
        assert_eq!(redactor.push("SECOND_PTY_TOKEN"), "SECOND_PTY_TOKEN");
        assert_eq!(redactor.finish(), "");
        assert!(!redactor.had_redaction);
    }

    #[test]
    fn split_anthropic_secret_never_leaks() {
        let secret = "sk-ant-api03-TEST0123456789abcdefghij";
        let chunks = [
            "prefix ",
            "sk-ant-",
            "api03-TEST",
            "0123456789",
            "abcdefghij",
            " suffix",
        ];
        let mut redactor = StreamRedactor::new();
        let mut out = String::new();
        for chunk in chunks {
            let piece = redactor.push(chunk);
            assert!(!piece.contains("TEST0123456789"));
            assert!(!piece.contains("abcdefghij"));
            assert!(!piece.contains("sk-ant"));
            out.push_str(&piece);
        }
        out.push_str(&redactor.finish());
        assert!(!out.contains(secret));
        assert!(out.contains("[REDACTED:provider_api_key]"));
        assert!(out.starts_with("prefix "));
        assert!(out.ends_with(" suffix"));
        assert!(redactor.had_redaction);
    }

    #[test]
    fn burst_120_single_char_deltas_stream_incrementally_and_preserve_payload() {
        let mut payload = String::new();
        for i in 0..12 {
            payload.push_str(&format!("SEG_{i:02}__"));
        }
        payload.push_str("END_BURST_120_CHARS_DONE");
        assert_eq!(payload.len(), 120);

        let mut redactor = StreamRedactor::new();
        let mut emitted = Vec::new();
        for ch in payload.chars() {
            let mut buf = [0u8; 4];
            let piece = redactor.push(ch.encode_utf8(&mut buf));
            if !piece.is_empty() {
                emitted.push(piece);
            }
        }
        let tail = redactor.finish();
        if !tail.is_empty() {
            emitted.push(tail);
        }
        assert!(
            emitted.len() >= 20,
            "expected >= 20 incremental deltas, got {}",
            emitted.len()
        );
        assert_eq!(emitted.concat(), payload);
    }

    /// Every shape `recode-redact@v1` knows, in some surrounding text.
    const EVERY_SHAPE: &[&str] = &[
        "hello sk-ant-api03-TEST0123456789abcdefghij world",
        "or sk-or-v1-0123456789abcdef0123456789abcdef here",
        "token Bearer abcdefghijklmnopqrstuvwxyz123456 done",
        "ghp_0123456789abcdefghijklmnopqrstuvwxyz!",
        "pat github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyz end",
        "slack xoxb-1234567890-abcdefghij more",
        "aws AKIAIOSFODNN7EXAMPLE and ASIAIOSFODNN7EXAMPLE.",
        "google AIzaSyA0123456789abcdefghijklmnopqrstuv ok",
        "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N ok",
        "url https://alice:hunter2secret@example.com/repo ",
        "API_TOKEN=abcdefghijklmnopqrstuvwx next",
        "export DB_PASSWORD=\"quoted value here\" then",
        "MY_SECRET: plainvalue123 then",
        r#"{"api_key": "super-secret-value-1234"} ok"#,
        "key -----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA0123\nabcdef==\n-----END RSA PRIVATE KEY----- after",
        "cut -----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC",
        "const DB_TOKEN = process.env.DB_TOKEN || \"hunter2\"; next",
        "DB_PASSWORD = os.environ.get(\"DB_PASSWORD\", \"hunter2\")\nnext",
        "DB_PASSWORD=${A}hunter2 next",
        "MIN_PASSWORD = 10, DB_PASSWORD=12345 next",
    ];

    /// Values that are no secrets, which come out as they went in however they are cut.
    const NO_SECRETS: &[&str] = &[
        "const MIN_PASSWORD = 10; next",
        "  GH_TOKEN: ${{ github.token }}\n  next",
        "DB_PASSWORD = os.environ[\"DB_PASSWORD\"]\nnext",
        "const DB_TOKEN = process.env.DB_TOKEN, x = 1",
        "APP_SECRET := os.Getenv(\"APP_SECRET\")",
        "{\"api_key\": \"${API_KEY}\"} next",
        "postgres://app:${DB_PASSWORD}@db/app next",
    ];

    fn streamed(chunks: &[&str]) -> String {
        let mut redactor = StreamRedactor::new();
        let mut got: String = chunks.iter().map(|chunk| redactor.push(chunk)).collect();
        got.push_str(&redactor.finish());
        got
    }

    #[test]
    fn every_secret_shape_redacts_across_three_way_and_one_character_splits() {
        for input in EVERY_SHAPE.iter().chain(NO_SECRETS) {
            let (expected, _) = redact_string(input);
            let secret = !NO_SECRETS.contains(input);
            assert_eq!(&expected != input, secret, "case must redact: {input}");
            let bounds: Vec<usize> = (0..=input.len())
                .filter(|&at| input.is_char_boundary(at))
                .collect();
            for &a in &bounds {
                for &b in bounds.iter().filter(|&&b| b >= a) {
                    let got = streamed(&[&input[..a], &input[a..b], &input[b..]]);
                    assert_eq!(got, expected, "splits {a},{b} of {input:?}");
                }
            }
            let chars: Vec<String> = input.chars().map(String::from).collect();
            let chars: Vec<&str> = chars.iter().map(String::as_str).collect();
            assert_eq!(
                streamed(&chars),
                expected,
                "one character at a time: {input:?}"
            );
        }
    }

    #[test]
    fn a_text_that_comes_in_single_characters_is_hidden_as_the_shared_cases_say() {
        let cases = include_str!("../../recode-tape/tests/recode-redact-v1.json");
        let cases: serde_json::Value = serde_json::from_str(cases).unwrap();
        for case in cases["cases"].as_array().unwrap() {
            let input = case["input"].as_str().unwrap();
            let chars: Vec<String> = input.chars().map(String::from).collect();
            let chars: Vec<&str> = chars.iter().map(String::as_str).collect();
            let expected = case["output"].as_str().unwrap_or(input);
            assert_eq!(streamed(&chars), expected, "{}", case["name"]);
        }
    }

    #[test]
    fn all_secret_shapes_redact_across_arbitrary_two_way_splits() {
        let cases = [
            "hello sk-ant-api03-TEST0123456789abcdefghij world",
            "token Bearer abcdefghijklmnopqrstuvwxyz123456 done",
            "ghp_0123456789abcdefghijklmnopqrstuvwxyz!",
            "url https://alice:hunter2secret@example.com/repo ",
            "API_TOKEN=abcdefghijklmnopqrstuvwx next",
            r#"{"api_key": "super-secret-value-1234"} ok"#,
        ];
        for input in cases {
            let (expected, _) = redact_string(input);
            assert_ne!(expected, input, "case must redact: {input}");
            for split in 0..=input.len() {
                if !input.is_char_boundary(split) {
                    continue;
                }
                let mut redactor = StreamRedactor::new();
                let mut got = redactor.push(&input[..split]);
                got.push_str(&redactor.push(&input[split..]));
                got.push_str(&redactor.finish());
                assert_eq!(got, expected, "mismatch at split {split} for {input}");
            }
        }
    }
}
