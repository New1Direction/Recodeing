//! Real-time egress policy evaluation, scoped overrides, and structured non-fatal denials
//! for `orbd` profiles (`Offline`, `DocsRegistries`, `ProjectAllowlist`, `Custom`).

use recode_core::walkaway::{
    EgressAuditEntry, EgressProfile, OverrideScope, PolicyVerdict, host_matches_allowlist,
    normalize_host_pattern,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Result of evaluating one outbound connection attempt against `orbd` policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EgressDecision {
    pub allowed: bool,
    pub verdict: PolicyVerdict,
    pub reason: String,
    pub entry: EgressAuditEntry,
}

/// Live counts of allowed and blocked attempts observed by an `EgressPolicyEngine`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EgressCounts {
    pub allowed: u64,
    pub blocked: u64,
}

#[derive(Default)]
struct OverrideState {
    allow_for_run: BTreeSet<String>,
    allow_once: HashMap<String, u32>,
}

/// Thread-safe, fail-closed `orbd` egress policy engine for a single run.
pub struct EgressPolicyEngine {
    run_id: String,
    profile: EgressProfile,
    base_allowlist: Vec<String>,
    overrides: Mutex<OverrideState>,
    next_seq: AtomicU64,
    allowed_count: AtomicU64,
    blocked_count: AtomicU64,
}

impl EgressPolicyEngine {
    /// Create a policy engine from a Walk Away `EgressProfile` and optional extra allowlist.
    pub fn new(
        run_id: impl Into<String>,
        profile: EgressProfile,
        custom_allowlist: &[String],
    ) -> Self {
        let mut base = profile.default_allowlist();
        if !matches!(profile, EgressProfile::Offline) {
            for entry in custom_allowlist {
                if let Some(norm) = normalize_host_pattern(entry)
                    && !base.contains(&norm)
                {
                    base.push(norm);
                }
            }
        }
        Self {
            run_id: run_id.into(),
            profile,
            base_allowlist: base,
            overrides: Mutex::new(OverrideState::default()),
            next_seq: AtomicU64::new(1),
            allowed_count: AtomicU64::new(0),
            blocked_count: AtomicU64::new(0),
        }
    }

    pub fn profile(&self) -> EgressProfile {
        self.profile
    }

    pub fn counts(&self) -> EgressCounts {
        EgressCounts {
            allowed: self.allowed_count.load(Ordering::Relaxed),
            blocked: self.blocked_count.load(Ordering::Relaxed),
        }
    }

    /// Record a scoped override (`AllowOnce` or `AllowForRun`) for `host`.
    /// Returns the normalized host pattern, or `None` if `host` is invalid/empty.
    pub fn apply_override(&self, host: &str, scope: OverrideScope) -> Option<String> {
        let normalized = normalize_host_pattern(host)?;
        let mut guard = self
            .overrides
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match scope {
            OverrideScope::AllowOnce => {
                let entry = guard.allow_once.entry(normalized.clone()).or_insert(0);
                *entry = entry.saturating_add(1);
            }
            OverrideScope::AllowForRun => {
                guard.allow_for_run.insert(normalized.clone());
            }
        }
        Some(normalized)
    }

    /// Current effective allowlist including run-scoped overrides (for diagnostics/UI).
    pub fn active_allowlist(&self) -> Vec<String> {
        let mut out: BTreeSet<String> = self.base_allowlist.iter().cloned().collect();
        let guard = self
            .overrides
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for host in &guard.allow_for_run {
            out.insert(host.clone());
        }
        out.into_iter().collect()
    }

    /// Evaluate an outbound host request. Consumes an `AllowOnce` ticket if matched.
    pub fn evaluate(&self, method: &str, host: &str, port: u16) -> EgressDecision {
        let normalized_host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        let (allowed, reason, override_scope) = if normalized_host.is_empty() {
            (false, "empty host denied (fail-closed)".to_string(), None)
        } else if self.consume_allow_once(&normalized_host) {
            (
                true,
                "allowed by one-time operator override".to_string(),
                Some(OverrideScope::AllowOnce),
            )
        } else if self.matches_run_override(&normalized_host) {
            (
                true,
                "allowed by run-scoped operator override".to_string(),
                Some(OverrideScope::AllowForRun),
            )
        } else if host_matches_allowlist(&self.base_allowlist, &normalized_host) {
            (
                true,
                format!("allowed by {} profile allowlist", self.profile.as_str()),
                None,
            )
        } else {
            (
                false,
                format!(
                    "blocked by orbd {} policy: host `{normalized_host}` is not in allowlist",
                    self.profile.as_str()
                ),
                None,
            )
        };

        let verdict = if allowed {
            self.allowed_count.fetch_add(1, Ordering::Relaxed);
            PolicyVerdict::Allowed
        } else {
            self.blocked_count.fetch_add(1, Ordering::Relaxed);
            PolicyVerdict::Blocked
        };

        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let entry = EgressAuditEntry {
            id: format!("egr-{}-{seq}", self.run_id),
            run_id: self.run_id.clone(),
            seq,
            timestamp_ms: now_ms(),
            source: "orbd".to_string(),
            target: normalized_host,
            method: method.to_ascii_uppercase(),
            port: Some(port),
            verdict,
            reason: reason.clone(),
            override_scope,
        };

        EgressDecision {
            allowed,
            verdict,
            reason,
            entry,
        }
    }

    fn consume_allow_once(&self, host: &str) -> bool {
        let mut guard = self
            .overrides
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let matched_key = guard
            .allow_once
            .iter()
            .find(|(pat, count)| {
                **count > 0 && host_matches_allowlist(std::slice::from_ref(*pat), host)
            })
            .map(|(k, _)| k.clone());
        if let Some(key) = matched_key {
            if let Some(count) = guard.allow_once.get_mut(&key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.allow_once.remove(&key);
                }
            }
            return true;
        }
        false
    }

    fn matches_run_override(&self, host: &str) -> bool {
        let guard = self
            .overrides
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let patterns: Vec<String> = guard.allow_for_run.iter().cloned().collect();
        host_matches_allowlist(&patterns, host)
    }
}

/// Build an HTTP/1.1 `403 Forbidden` structured JSON denial so agents receive a clean,
/// non-fatal containment response and can adapt instead of crashing.
pub fn structured_denial_http_response(
    run_id: Option<&str>,
    host: &str,
    port: u16,
    reason: &str,
) -> Vec<u8> {
    let body = serde_json::json!({
        "error": "egress_blocked",
        "source": "orbd",
        "verdict": "BLOCKED",
        "non_fatal": true,
        "run_id": run_id,
        "host": host,
        "port": port,
        "reason": reason,
        "hint": "Outbound request blocked by orbd egress policy. Continue offline or ask the user for a scoped override."
    })
    .to_string();
    format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nX-Recode-Orbd-Verdict: BLOCKED\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
    .into_bytes()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_blocks_all_and_allow_once_consumes_exactly_once() {
        let engine = EgressPolicyEngine::new("run-1", EgressProfile::Offline, &[]);
        let d1 = engine.evaluate("GET", "example.com", 443);
        assert!(!d1.allowed);
        assert_eq!(d1.verdict, PolicyVerdict::Blocked);
        assert_eq!(
            engine.counts(),
            EgressCounts {
                allowed: 0,
                blocked: 1
            }
        );

        assert_eq!(
            engine.apply_override("example.com", OverrideScope::AllowOnce),
            Some("example.com".to_string())
        );

        let d2 = engine.evaluate("GET", "example.com", 443);
        assert!(d2.allowed);
        assert_eq!(d2.verdict, PolicyVerdict::Allowed);
        assert_eq!(d2.entry.override_scope, Some(OverrideScope::AllowOnce));

        // Second attempt must be blocked again after one-time ticket is consumed.
        let d3 = engine.evaluate("GET", "example.com", 443);
        assert!(!d3.allowed);
        assert_eq!(d3.verdict, PolicyVerdict::Blocked);
        assert_eq!(
            engine.counts(),
            EgressCounts {
                allowed: 1,
                blocked: 2
            }
        );
    }

    #[test]
    fn docs_registries_and_allow_for_run_work_together() {
        let engine = EgressPolicyEngine::new("run-2", EgressProfile::DocsRegistries, &[]);
        assert!(engine.evaluate("CONNECT", "crates.io", 443).allowed);
        assert!(
            !engine
                .evaluate("CONNECT", "telemetry.evil.example", 443)
                .allowed
        );

        engine.apply_override("api.internal.test", OverrideScope::AllowForRun);
        let d = engine.evaluate("GET", "v1.api.internal.test", 443);
        assert!(d.allowed);
        assert_eq!(d.entry.override_scope, Some(OverrideScope::AllowForRun));
        assert!(engine.evaluate("POST", "api.internal.test", 443).allowed);
    }

    #[test]
    fn structured_denial_contains_valid_json() {
        let resp = structured_denial_http_response(
            Some("run-3"),
            "blocked.example",
            443,
            "not in allowlist",
        );
        let text = String::from_utf8(resp).expect("utf8");
        assert!(text.starts_with("HTTP/1.1 403 Forbidden\r\n"));
        let (_, body) = text.split_once("\r\n\r\n").expect("body");
        let parsed: serde_json::Value = serde_json::from_str(body).expect("json");
        assert_eq!(parsed["error"], "egress_blocked");
        assert_eq!(parsed["non_fatal"], true);
        assert_eq!(parsed["host"], "blocked.example");
    }
}
