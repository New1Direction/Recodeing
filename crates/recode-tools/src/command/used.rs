//! When a command ran and what it used, for whoever looks at it later. The model is not told.

use recode_core::config::BoothNetwork;
use recode_ffi::ProcessResult;
use serde_json::{Value, json};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Taken right before a command starts.
pub(super) struct Began {
    clock: SystemTime,
    since: Instant,
}

impl Began {
    pub(super) fn now() -> Self {
        Self {
            clock: SystemTime::now(),
            since: Instant::now(),
        }
    }

    /// To be asked for right after the command ended. Times are in microseconds, since the Unix epoch for when it was.
    pub(super) fn until_now(&self, result: &ProcessResult, network: BoothNetwork) -> Value {
        let us = |time: std::time::Duration| u64::try_from(time.as_micros()).unwrap_or(u64::MAX);
        let started = us(self.clock.duration_since(UNIX_EPOCH).unwrap_or_default());
        let mut told = json!({
            "started_us": started,
            "ended_us": started.saturating_add(us(self.since.elapsed())),
            // What the sandbox let it reach, when it ran in one.
            "network": network,
        });
        if let Some(usage) = result.usage {
            told["cpu_us"] = json!(usage.cpu_us);
            if let Some(peak) = usage.peak_bytes {
                told["peak_bytes"] = json!(peak);
            }
        }
        told
    }
}
