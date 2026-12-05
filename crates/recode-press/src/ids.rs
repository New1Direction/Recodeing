//! Pressing ids: 128 random bits as 26 characters of lowercase base32 (RFC 4648, no padding), so
//! a URL that names one cannot be guessed.

use crate::PressError;
use std::fmt;

const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const LEN: usize = 26;

/// The id of one pressing.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PressingId(String);

impl PressingId {
    /// A fresh random id.
    ///
    /// # Panics
    /// If the operating system has no randomness to give, which no supported system lacks.
    pub fn new() -> PressingId {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).expect("the system random source failed");
        PressingId(encode(&bytes))
    }

    /// An id as it appears in a URL or a tool call.
    pub fn parse(text: &str) -> Result<PressingId, PressError> {
        let valid = text.len() == LEN && text.bytes().all(|b| ALPHABET.contains(&b));
        // 26 characters carry 130 bits; the last character holds 3 bits of id and 2 zero bits.
        let last_is_canonical = valid && symbol(text.as_bytes()[LEN - 1]) & 0b11 == 0;
        if !last_is_canonical {
            return Err(PressError::Invalid(format!(
                "{text:?} is not a pressing id (26 characters, a-z and 2-7)"
            )));
        }
        Ok(PressingId(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for PressingId {
    fn default() -> Self {
        PressingId::new()
    }
}

impl serde::Serialize for PressingId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl fmt::Display for PressingId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn symbol(byte: u8) -> u8 {
    ALPHABET.iter().position(|b| *b == byte).unwrap_or(0) as u8
}

fn encode(bytes: &[u8; 16]) -> String {
    let mut out = String::with_capacity(LEN);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in bytes {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}
