//! Redaction for the tape and stored conversation data, the check of what is pushed to a Git remote, and what is
//! done with a checkout that can hold unsaved work.
//!
//! # Limits
//! The `recode-redact@v1` policy recognizes specified credential shapes; it cannot identify every
//! possible secret. The append-only tape writer is not yet implemented.

pub mod checkout;
pub mod memory;
pub mod outgoing;
pub mod preference;
pub mod receipt;
pub mod redact;
