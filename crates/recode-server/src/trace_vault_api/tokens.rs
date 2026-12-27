//! The token counts of exported conversations. A count the provider did not give is unknown: `null`
//! in the files and "unknown" in the description, never zero.

use recode_core::Usage;
use serde_json::{Value, json};

/// One conversation's counts.
pub(super) fn of(usage: &Usage) -> Value {
    json!({
        "input": usage.input,
        "output": usage.output,
        "cache_read": usage.cache_read,
        "cache_write": usage.cache_write,
    })
}

/// The sum, or `None` when either part is not known.
pub(super) fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    Some(a?.saturating_add(b?))
}

pub(super) fn text(count: Option<u64>) -> String {
    count.map_or_else(|| "unknown".to_owned(), |count| count.to_string())
}
