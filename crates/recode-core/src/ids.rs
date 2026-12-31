//! Identifiers.
//!
//! A take is `tk_` followed by a 26-character lowercase ULID: 48 bits of milliseconds, then 80
//! random bits, in Crockford base32. Ids sort by creation time as plain strings.

use crate::names::{MESSAGE_PREFIX, RUN_PREFIX, TAKE_PREFIX};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

const CROCKFORD: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
const ULID_LEN: usize = 26;

/// Why an identifier failed to parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("identifier must start with `{expected}`")]
    Prefix { expected: &'static str },
    #[error("identifier body must be 26 base32 characters")]
    Body,
}

impl crate::Coded for IdError {
    fn code(&self) -> &'static str {
        match self {
            Self::Prefix { .. } => "id_prefix_invalid",
            Self::Body => "id_body_invalid",
        }
    }
}

/// Build a ULID body from a millisecond timestamp and ten random bytes.
pub fn ulid_from_parts(unix_ms: u64, random: [u8; 10]) -> String {
    let mut value: u128 = ((unix_ms as u128) & 0xFFFF_FFFF_FFFF) << 80;
    for (i, byte) in random.iter().enumerate() {
        value |= (*byte as u128) << (8 * (9 - i));
    }
    let mut out = [0u8; ULID_LEN];
    for (i, slot) in out.iter_mut().enumerate() {
        let shift = 5 * (ULID_LEN - 1 - i);
        *slot = CROCKFORD[((value >> shift) & 0x1F) as usize];
    }
    // All bytes come from CROCKFORD, which is ASCII.
    String::from_utf8(out.to_vec()).unwrap_or_default()
}

/// A ULID body that nobody has yet, for ids whose form somebody else decides.
pub fn fresh_ulid() -> String {
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut random = [0u8; 10];
    if getrandom::fill(&mut random).is_err() {
        // No OS randomness: fall back to the clock's nanoseconds so ids stay distinct within a process.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        random.copy_from_slice(&nanos.to_be_bytes()[6..16]);
    }
    ulid_from_parts(unix_ms, random)
}

fn valid_body(body: &str) -> bool {
    body.len() == ULID_LEN && body.bytes().all(|b| CROCKFORD.contains(&b))
}

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident, $prefix:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// A new identifier stamped with the current time.
            pub fn new() -> Self {
                Self(format!("{}{}", $prefix, fresh_ulid()))
            }

            /// Parse and validate. Accepts upper or lower case.
            pub fn parse(text: &str) -> Result<Self, IdError> {
                let lower = text.trim().to_ascii_lowercase();
                let body = lower.strip_prefix($prefix).ok_or(IdError::Prefix { expected: $prefix })?;
                if !valid_body(body) {
                    return Err(IdError::Body);
                }
                Ok(Self(lower))
            }

            /// Build from parts. For tests and deterministic replays.
            pub fn from_parts(unix_ms: u64, random: [u8; 10]) -> Self {
                Self(format!("{}{}", $prefix, ulid_from_parts(unix_ms, random)))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// When it was made, in milliseconds since the Unix epoch.
            pub fn unix_ms(&self) -> u64 {
                let time = self.0[$prefix.len()..].bytes().take(ULID_LEN - 16);
                time.fold(0, |ms, digit| {
                    let value = CROCKFORD.iter().position(|known| *known == digit);
                    (ms << 5) | value.unwrap_or(0) as u64
                })
            }

            /// The first eight characters after the prefix. Enough to tell takes apart on screen.
            pub fn short(&self) -> &str {
                let body = &self.0[$prefix.len()..];
                &body[..8.min(body.len())]
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl std::str::FromStr for $name {
            type Err = IdError;
            fn from_str(s: &str) -> Result<Self, IdError> {
                Self::parse(s)
            }
        }
    };
}

id_type!(
    /// One conversation with the agent.
    TakeId,
    TAKE_PREFIX
);
id_type!(
    /// One message inside a take.
    MessageId,
    MESSAGE_PREFIX
);
id_type!(
    /// One run of the agent loop: a user message through to the turn's end. Overdubs get their own.
    RunId,
    RUN_PREFIX
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_prefix_and_length() {
        let id = TakeId::new();
        assert!(id.as_str().starts_with("tk_"));
        assert_eq!(id.as_str().len(), 3 + 26);
        assert_eq!(id.short().len(), 8);
    }

    #[test]
    fn ids_sort_by_time() {
        let early = TakeId::from_parts(1_000, [0xFF; 10]);
        let late = TakeId::from_parts(2_000, [0x00; 10]);
        assert!(early < late);
    }

    #[test]
    fn parse_round_trips_and_lowercases() {
        let id = MessageId::from_parts(1_700_000_000_000, [7; 10]);
        let upper = id.as_str().to_ascii_uppercase().replace("MSG_", "msg_");
        assert_eq!(MessageId::parse(&upper), Ok(id.clone()));
        assert_eq!(id.to_string().parse::<MessageId>(), Ok(id));
    }

    #[test]
    fn an_id_says_when_it_was_made() {
        for ms in [0, 1, 1_798_579_542_937, 0xFFFF_FFFF_FFFF] {
            assert_eq!(MessageId::from_parts(ms, [0xFF; 10]).unix_ms(), ms);
        }
    }

    #[test]
    fn parse_rejects_wrong_prefix_and_body() {
        assert_eq!(
            TakeId::parse("msg_01234567890123456789012345"),
            Err(IdError::Prefix { expected: "tk_" })
        );
        assert_eq!(TakeId::parse("tk_short"), Err(IdError::Body));
        assert_eq!(
            TakeId::parse("tk_0123456789012345678901234u"),
            Err(IdError::Body)
        );
    }

    #[test]
    fn known_vector() {
        // 0 ms and zero randomness is all zeros; max timestamp starts with `7z`.
        assert_eq!(ulid_from_parts(0, [0; 10]), "0".repeat(26));
        assert!(ulid_from_parts(0xFFFF_FFFF_FFFF, [0; 10]).starts_with("7zzzzzzzzz"));
    }
}
