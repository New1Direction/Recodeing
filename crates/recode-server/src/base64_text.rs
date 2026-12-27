//! Pictures and packed projects as text: standard Base64, for the whole server.

use base64::Engine as _;
use base64::alphabet::STANDARD as LETTERS;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};

/// Some programs leave bits after the last byte. They mean nothing, so they are no error.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &LETTERS,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

pub(crate) fn encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// The bytes of `text`, which can be broken into lines. The error says what is wrong with it.
pub(crate) fn decode(text: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let text: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    LENIENT.decode(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_come_back_from_their_text_and_other_text_is_refused() {
        for (bytes, text) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v")] {
            assert_eq!(encode(bytes.as_bytes()), text);
            assert_eq!(decode(text).unwrap(), bytes.as_bytes());
        }
        assert_eq!(decode(" Zm\r\n9v\n").unwrap(), b"foo", "in lines");
        assert_eq!(decode("Zh==").unwrap(), b"f", "with bits after the end");
        for wrong in [
            "Zg", "Zg=", "Z", "Zm9v=", "Zg==Zg==", "Z=9v", "Zm-v", "Zm9é",
        ] {
            assert!(decode(wrong).is_err(), "{wrong}");
        }
    }
}
