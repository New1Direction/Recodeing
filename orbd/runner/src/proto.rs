//! Wire protocol between `orbd host runnerd` (control host) and runners.
//!
//! Transport is plain HTTP/1.1 meant for a private path (loopback, SSH
//! tunnel, Tailscale). Authenticity does not depend on the transport:
//! * every runner request is signed with the runner's Ed25519 machine key
//!   over (method, path, timestamp, nonce, sha256(body)); the host rejects
//!   stale timestamps and reused nonces;
//! * every host response is signed with the host's Ed25519 key over
//!   (request nonce, sha256(body)), and the runner pins that key at
//!   enrollment via the fingerprint embedded in the one-time token.
//!
//! Confidentiality is NOT provided: run it over a private network.
use anyhow::{bail, Context, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PROTOCOL: &str = "orbd-runner/1";
pub const MAX_CLOCK_SKEW_MS: i64 = 120_000;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

pub fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("OS randomness");
    b
}

pub fn new_signing_key() -> SigningKey {
    SigningKey::from_bytes(&random_bytes::<32>())
}

pub fn signing_key_from_hex(h: &str) -> Result<SigningKey> {
    let b: [u8; 32] = hex::decode(h)?.try_into().map_err(|_| anyhow::anyhow!("bad key length"))?;
    Ok(SigningKey::from_bytes(&b))
}

pub fn public_hex(k: &SigningKey) -> String {
    hex::encode(k.verifying_key().to_bytes())
}

/// Short, human-checkable identity of a public key.
pub fn fingerprint(public_hex: &str) -> String {
    sha256_hex(public_hex.as_bytes())[..32].to_string()
}

pub fn sign_hex(k: &SigningKey, msg: &str) -> String {
    hex::encode(k.sign(msg.as_bytes()).to_bytes())
}

pub fn verify_hex(public_hex: &str, msg: &str, sig_hex: &str) -> bool {
    let Ok(pk) = hex::decode(public_hex) else { return false };
    let Ok(pk): Result<[u8; 32], _> = pk.try_into() else { return false };
    let Ok(vk) = VerifyingKey::from_bytes(&pk) else { return false };
    let Ok(sig) = hex::decode(sig_hex) else { return false };
    let Ok(sig): Result<[u8; 64], _> = sig.try_into() else { return false };
    vk.verify(msg.as_bytes(), &Signature::from_bytes(&sig)).is_ok()
}

pub fn request_message(method: &str, path: &str, ts: i64, nonce: &str, body: &[u8]) -> String {
    format!("{PROTOCOL}\nreq\n{method}\n{path}\n{ts}\n{nonce}\n{}", sha256_hex(body))
}

pub fn response_message(nonce: &str, status: u16, body: &[u8]) -> String {
    format!("{PROTOCOL}\nresp\n{nonce}\n{status}\n{}", sha256_hex(body))
}

/// `orbdrt1.<secret hex>.<host key fingerprint>`
pub struct EnrollToken {
    pub secret: String,
    pub host_fingerprint: String,
}

impl EnrollToken {
    pub fn parse(s: &str) -> Result<Self> {
        let parts: Vec<&str> = s.trim().split('.').collect();
        if parts.len() != 3 || parts[0] != "orbdrt1" || parts[1].len() != 64 || parts[2].len() != 32 {
            bail!("malformed enrollment token");
        }
        Ok(Self { secret: parts[1].into(), host_fingerprint: parts[2].into() })
    }

    pub fn render(secret: &str, host_fingerprint: &str) -> String {
        format!("orbdrt1.{secret}.{host_fingerprint}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Capabilities {
    pub os: String,
    pub arch: String,
    pub os_version: Option<String>,
    pub cpus: usize,
    pub max_concurrent: usize,
    /// toolchain -> version line
    pub toolchains: std::collections::BTreeMap<String, String>,
    /// operations this runner will execute
    pub operations: Vec<String>,
    pub runner_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceRef {
    pub sha256: String,
    pub size: u64,
    /// git HEAD, working-tree id and dirtiness of the exported workspace
    pub identity: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Limits {
    pub max_log_bytes: u64,
    pub max_artifact_bytes: u64,
    pub max_source_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_log_bytes: 4 << 20, max_artifact_bytes: 64 << 20, max_source_bytes: 256 << 20 }
    }
}

/// A leased job as handed to a runner.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JobSpec {
    pub job_id: String,
    pub attempt: i64,
    pub fence_token: i64,
    pub root_goal_id: String,
    pub operation: String,
    pub args: serde_json::Value,
    pub source: SourceRef,
    pub deadline_at: i64,
    pub timeout_secs: u64,
    pub limits: Limits,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArtifactRef {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Diagnostic {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub severity: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TestSummary {
    pub passed: Option<u64>,
    pub failed: Option<u64>,
}

/// What a runner reports. The host verifies every artifact digest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JobResult {
    pub job_id: String,
    pub fence_token: i64,
    /// succeeded | failed | timed_out | rejected | error
    pub status: String,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub started_at: i64,
    pub finished_at: i64,
    pub argv: Vec<String>,
    pub tests: TestSummary,
    pub diagnostics: Vec<Diagnostic>,
    pub artifacts: Vec<ArtifactRef>,
    pub log_tail: String,
    pub detail: Option<String>,
}

/// A runner's view of a job it holds, sent on every heartbeat so the host
/// can reconcile after disconnects without re-running anything.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocalJob {
    pub job_id: String,
    pub fence_token: i64,
    /// running | finished | interrupted
    pub status: String,
}

pub fn identity_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub fn sha_ok(s: &str) -> bool {
    s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

pub fn require(cond: bool, msg: &str) -> Result<()> {
    if !cond {
        bail!("{msg}");
    }
    Ok(())
}

pub fn parse_json<T: for<'de> Deserialize<'de>>(b: &[u8]) -> Result<T> {
    serde_json::from_slice(b).context("invalid JSON")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_bind_every_field() {
        let k = new_signing_key();
        let pk = public_hex(&k);
        let m = request_message("POST", "/v1/poll", 5, "n1", b"{}");
        let sig = sign_hex(&k, &m);
        assert!(verify_hex(&pk, &m, &sig));
        for other in [
            request_message("GET", "/v1/poll", 5, "n1", b"{}"),
            request_message("POST", "/v1/heartbeat", 5, "n1", b"{}"),
            request_message("POST", "/v1/poll", 6, "n1", b"{}"),
            request_message("POST", "/v1/poll", 5, "n2", b"{}"),
            request_message("POST", "/v1/poll", 5, "n1", b"{ }"),
        ] {
            assert!(!verify_hex(&pk, &other, &sig), "{other}");
        }
        assert!(!verify_hex(&public_hex(&new_signing_key()), &m, &sig));
        assert!(!verify_hex(&pk, &m, "00"));
    }

    #[test]
    fn enrollment_tokens_round_trip_and_reject_garbage() {
        let t = EnrollToken::render(&"a".repeat(64), &"b".repeat(32));
        let p = EnrollToken::parse(&t).unwrap();
        assert_eq!((p.secret.len(), p.host_fingerprint.len()), (64, 32));
        for bad in ["", "orbdrt1.x.y", "orbdrt2.aaaa.bbbb", &t.replace("orbdrt1", "orbdrt0")] {
            assert!(EnrollToken::parse(bad).is_err(), "{bad}");
        }
    }
}
