//! Redaction for the tape and stored conversation data.
//!
//! # Limits
//! The `recode-redact@v1` policy recognizes specified credential shapes; it cannot identify every
//! possible secret. The append-only tape writer is not yet implemented.

pub mod memory;
pub mod preference;
pub mod receipt;
pub mod redact;
