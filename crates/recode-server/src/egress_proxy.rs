//! Per-run fail-closed loopback `orbd` egress proxy with live audit telemetry and scoped overrides.
//!
//! Enforces `Offline`, `Docs & Registries`, `Project Allowlist`, and `Custom` profiles for local
//! Walk Away runs, returning non-fatal structured JSON `403` denials on blocked hosts so agents
//! can adapt instead of crashing.

use crate::stop_signal::StopSignal;
use recode_core::walkaway::{
    EgressAuditEntry, EgressProfile, OverrideScope, PolicyVerdict, host_matches_allowlist,
    normalize_host_pattern,
};
use std::collections::{BTreeSet, HashMap};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Callback invoked for every allowed or blocked outbound attempt.
pub type EgressAuditHook = Arc<dyn Fn(EgressAuditEntry, u64, u64) + Send + Sync>;

#[derive(Default)]
struct OverrideState {
    allow_for_run: BTreeSet<String>,
    allow_once: HashMap<String, u32>,
}

struct ProxyInner {
    run_id: String,
    profile: EgressProfile,
    base_allowlist: Vec<String>,
    overrides: Mutex<OverrideState>,
    test_upstreams: Mutex<HashMap<String, SocketAddr>>,
    next_seq: AtomicU64,
    allowed_count: AtomicU64,
    blocked_count: AtomicU64,
    alive: AtomicBool,
    shutdown: StopSignal,
    on_audit: EgressAuditHook,
}

/// Running loopback `orbd` egress proxy bound to `127.0.0.1:<ephemeral>`.
#[derive(Clone)]
pub struct EgressProxyHandle {
    addr: SocketAddr,
    inner: Arc<ProxyInner>,
}

impl EgressProxyHandle {
    /// Start a fail-closed loopback egress proxy for `run_id`.
    /// If binding fails, callers MUST fail closed and halt the run.
    pub async fn start(
        run_id: String,
        profile: EgressProfile,
        custom_allowlist: &[String],
        initial_run_overrides: &[String],
        on_audit: EgressAuditHook,
    ) -> Result<Self, std::io::Error> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;

        let mut base_allowlist = profile.default_allowlist();
        if !matches!(profile, EgressProfile::Offline) {
            for host in custom_allowlist {
                if let Some(norm) = normalize_host_pattern(host)
                    && !base_allowlist.contains(&norm)
                {
                    base_allowlist.push(norm);
                }
            }
        }

        let mut overrides = OverrideState::default();
        for host in initial_run_overrides {
            if let Some(norm) = normalize_host_pattern(host) {
                overrides.allow_for_run.insert(norm);
            }
        }

        let inner = Arc::new(ProxyInner {
            run_id,
            profile,
            base_allowlist,
            overrides: Mutex::new(overrides),
            test_upstreams: Mutex::new(HashMap::new()),
            next_seq: AtomicU64::new(1),
            allowed_count: AtomicU64::new(0),
            blocked_count: AtomicU64::new(0),
            alive: AtomicBool::new(true),
            shutdown: StopSignal::default(),
            on_audit,
        });

        let task_inner = inner.clone();
        tokio::spawn(async move {
            run_accept_loop(listener, task_inner).await;
        });

        Ok(Self { addr, inner })
    }

    /// Proxy URL suitable for `HTTP_PROXY` / `HTTPS_PROXY`.
    pub fn proxy_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Loopback socket address of this proxy.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Whether the proxy accept loop is still alive (used for fail-closed health checks).
    pub fn is_alive(&self) -> bool {
        self.inner.alive.load(Ordering::Acquire)
    }

    /// Current `(allowed, blocked)` counters.
    pub fn counts(&self) -> (u64, u64) {
        (
            self.inner.allowed_count.load(Ordering::Relaxed),
            self.inner.blocked_count.load(Ordering::Relaxed),
        )
    }

    /// Current effective allowlist (base profile + run-scoped overrides).
    pub fn active_allowlist(&self) -> Vec<String> {
        let mut out: BTreeSet<String> = self.inner.base_allowlist.iter().cloned().collect();
        let guard = self
            .inner
            .overrides
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for host in &guard.allow_for_run {
            out.insert(host.clone());
        }
        out.into_iter().collect()
    }

    /// Register a local loopback upstream address for a synthetic hostname (used by offline
    /// verification harnesses so Gate 3 tests real HTTP proxy enforcement without internet access).
    pub fn register_test_upstream(&self, host: &str, upstream: SocketAddr) {
        if let Some(norm) = normalize_host_pattern(host) {
            let mut guard = self
                .inner
                .test_upstreams
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            guard.insert(norm, upstream);
        }
    }

    /// Apply a live operator override (`AllowOnce` or `AllowForRun`).
    pub fn apply_override(&self, host: &str, scope: OverrideScope) -> Option<String> {
        let norm = normalize_host_pattern(host)?;
        let mut guard = self
            .inner
            .overrides
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match scope {
            OverrideScope::AllowOnce => {
                let n = guard.allow_once.entry(norm.clone()).or_insert(0);
                *n = n.saturating_add(1);
            }
            OverrideScope::AllowForRun => {
                guard.allow_for_run.insert(norm.clone());
            }
        }
        Some(norm)
    }

    /// Stop the accept loop cleanly.
    pub fn shutdown(&self) {
        self.inner.alive.store(false, Ordering::Release);
        self.inner.shutdown.stop();
    }
}

async fn run_accept_loop(listener: TcpListener, inner: Arc<ProxyInner>) {
    loop {
        tokio::select! {
            _ = inner.shutdown.stopped() => {
                break;
            }
            accepted = listener.accept() => {
                let Ok((stream, _peer)) = accepted else {
                    break;
                };
                let handle = inner.clone();
                tokio::spawn(async move {
                    handle_client(stream, handle).await;
                });
            }
        }
    }
    inner.alive.store(false, Ordering::Release);
}

async fn handle_client(mut client: TcpStream, inner: Arc<ProxyInner>) {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    let head_end = loop {
        match tokio::time::timeout(Duration::from_secs(15), client.read(&mut chunk)).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
            Ok(Ok(n)) => buf.extend_from_slice(&chunk[..n]),
        }
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 32 * 1024 {
            let _ = client
                .write_all(
                    b"HTTP/1.1 431 Request Header Fields Too Large\r\nContent-Length: 0\r\n\r\n",
                )
                .await;
            return;
        }
    };

    let head_text = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let first_line = head_text.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("HTTP/1.1");

    if method.is_empty() || raw_target.is_empty() {
        let _ = client
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .await;
        return;
    }

    let (host, port, forward_path) = if method == "CONNECT" {
        let (h, p) = split_host_port(raw_target, 443);
        (h, p, String::new())
    } else {
        parse_http_proxy_target(raw_target, &head_text)
    };

    let (allowed, reason, override_scope) = evaluate_policy(&inner, &host);
    let verdict = if allowed {
        inner.allowed_count.fetch_add(1, Ordering::Relaxed);
        PolicyVerdict::Allowed
    } else {
        inner.blocked_count.fetch_add(1, Ordering::Relaxed);
        PolicyVerdict::Blocked
    };
    let allowed_total = inner.allowed_count.load(Ordering::Relaxed);
    let blocked_total = inner.blocked_count.load(Ordering::Relaxed);

    let seq = inner.next_seq.fetch_add(1, Ordering::Relaxed);
    let entry = EgressAuditEntry {
        id: format!("egr-{}-{seq}", inner.run_id),
        run_id: inner.run_id.clone(),
        seq,
        timestamp_ms: now_ms(),
        source: "orbd".to_string(),
        target: host.clone(),
        method: method.clone(),
        port: Some(port),
        verdict,
        reason: reason.clone(),
        override_scope,
    };
    (inner.on_audit)(entry, allowed_total, blocked_total);

    if !allowed {
        let resp = structured_denial_response(&inner.run_id, &host, port, &reason);
        let _ = client.write_all(&resp).await;
        return;
    }

    let test_upstream = {
        let guard = inner
            .test_upstreams
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.get(&host).copied()
    };

    let upstream_result = match test_upstream {
        Some(sock) => tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(sock)).await,
        None => {
            tokio::time::timeout(
                Duration::from_secs(10),
                TcpStream::connect((host.as_str(), port)),
            )
            .await
        }
    };

    let mut upstream = match upstream_result {
        Ok(Ok(stream)) => stream,
        _ => {
            let body = serde_json::json!({
                "error": "egress_upstream_unreachable",
                "source": "orbd",
                "host": host,
                "port": port,
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = client.write_all(resp.as_bytes()).await;
            return;
        }
    };

    if method == "CONNECT" {
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        let trailing = &buf[head_end + 4..];
        if !trailing.is_empty() && upstream.write_all(trailing).await.is_err() {
            return;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    } else {
        // Rewrite absolute-form request line to origin-form and close connection cleanly.
        let mut req = format!("{method} {forward_path} {version}\r\n");
        let mut saw_host = false;
        for line in head_text.lines().skip(1) {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("proxy-connection:") || lower.starts_with("connection:") {
                continue;
            }
            if lower.starts_with("host:") {
                saw_host = true;
            }
            req.push_str(line);
            req.push_str("\r\n");
        }
        if !saw_host {
            req.push_str(&format!("Host: {host}:{port}\r\n"));
        }
        req.push_str("Connection: close\r\n\r\n");
        if upstream.write_all(req.as_bytes()).await.is_err() {
            return;
        }
        let trailing = &buf[head_end + 4..];
        if !trailing.is_empty() && upstream.write_all(trailing).await.is_err() {
            return;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    }
}

fn evaluate_policy(inner: &ProxyInner, host: &str) -> (bool, String, Option<OverrideScope>) {
    let target = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if target.is_empty() {
        return (false, "empty host denied (fail-closed)".to_string(), None);
    }
    // Check AllowOnce ticket first (consumes exactly one).
    {
        let mut guard = inner
            .overrides
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let matched = guard
            .allow_once
            .iter()
            .find(|(pat, count)| {
                **count > 0 && host_matches_allowlist(std::slice::from_ref(*pat), &target)
            })
            .map(|(k, _)| k.clone());
        if let Some(key) = matched {
            if let Some(count) = guard.allow_once.get_mut(&key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    guard.allow_once.remove(&key);
                }
            }
            return (
                true,
                "allowed by one-time operator override".to_string(),
                Some(OverrideScope::AllowOnce),
            );
        }
        if guard
            .allow_for_run
            .iter()
            .any(|pat| host_matches_allowlist(std::slice::from_ref(pat), &target))
        {
            return (
                true,
                "allowed by run-scoped operator override".to_string(),
                Some(OverrideScope::AllowForRun),
            );
        }
    }
    if host_matches_allowlist(&inner.base_allowlist, &target) {
        return (
            true,
            format!("allowed by {} profile allowlist", inner.profile.as_str()),
            None,
        );
    }
    (
        false,
        format!(
            "blocked by orbd {} policy: host `{target}` is not in allowlist",
            inner.profile.as_str()
        ),
        None,
    )
}

fn structured_denial_response(run_id: &str, host: &str, port: u16, reason: &str) -> Vec<u8> {
    let body = serde_json::json!({
        "error": "egress_blocked",
        "source": "orbd",
        "verdict": "BLOCKED",
        "non_fatal": true,
        "run_id": run_id,
        "host": host,
        "port": port,
        "reason": reason,
        "hint": "Outbound request blocked by orbd egress policy. Continue offline or request a scoped override."
    })
    .to_string();
    format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nX-Recode-Orbd-Verdict: BLOCKED\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
    .into_bytes()
}

fn split_host_port(raw: &str, default_port: u16) -> (String, u16) {
    if let Some((h, p)) = raw.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        return (h.trim().trim_end_matches('.').to_ascii_lowercase(), port);
    }
    (
        raw.trim().trim_end_matches('.').to_ascii_lowercase(),
        default_port,
    )
}

fn parse_http_proxy_target(raw_target: &str, headers: &str) -> (String, u16, String) {
    if let Ok(parsed) = url::Url::parse(raw_target)
        && let Some(h) = parsed.host_str()
    {
        let port = parsed.port_or_known_default().unwrap_or(80);
        let mut path = parsed.path().to_string();
        if path.is_empty() {
            path.push('/');
        }
        if let Some(q) = parsed.query() {
            path.push('?');
            path.push_str(q);
        }
        return (h.trim_end_matches('.').to_ascii_lowercase(), port, path);
    }
    let host_header = headers
        .lines()
        .skip(1)
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("host").then_some(v.trim())
        })
        .unwrap_or("");
    let (h, p) = split_host_port(host_header, 80);
    let path = if raw_target.starts_with('/') {
        raw_target.to_string()
    } else {
        "/".to_string()
    };
    (h, p, path)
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

    #[tokio::test]
    async fn a_proxy_that_is_stopped_right_after_its_start_ends() {
        let nobody_listens: EgressAuditHook = Arc::new(|_, _, _| {});
        let profile = EgressProfile::Offline;
        let proxy = EgressProxyHandle::start("wa-1".into(), profile, &[], &[], nobody_listens);
        let proxy = proxy.await.expect("start");

        // Its loop has not had its turn yet.
        proxy.shutdown();

        let ended = async {
            while TcpStream::connect(proxy.local_addr()).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let ended = tokio::time::timeout(Duration::from_secs(10), ended).await;
        ended.expect("nobody answers there any more");
    }

    #[tokio::test]
    async fn allows_allowlisted_host_blocks_unlisted_and_honors_allow_once() {
        // Spawn a tiny local echo HTTP upstream so this test runs 100% offline.
        let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind upstream");
        let upstream_addr = upstream.local_addr().expect("upstream addr");
        tokio::spawn(async move {
            while let Ok((mut s, _)) = upstream.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    let _ = s.read(&mut buf).await;
                    let _ = s
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                });
            }
        });

        let events = Arc::new(Mutex::new(Vec::<EgressAuditEntry>::new()));
        let hook_events = events.clone();
        let proxy = EgressProxyHandle::start(
            "wa-proxy-test".to_string(),
            EgressProfile::Custom,
            &["allowed.localtest".to_string()],
            &[],
            Arc::new(move |entry, _, _| {
                hook_events.lock().expect("lock").push(entry);
            }),
        )
        .await
        .expect("start proxy");

        proxy.register_test_upstream("allowed.localtest", upstream_addr);
        proxy.register_test_upstream("blocked.localtest", upstream_addr);

        let client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(proxy.proxy_url()).expect("proxy"))
            .build()
            .expect("client");

        let ok = client
            .get("http://allowed.localtest/ping")
            .send()
            .await
            .expect("allowed request");
        assert_eq!(ok.status(), reqwest::StatusCode::OK);
        assert_eq!(ok.text().await.expect("body"), "ok");

        let blocked = client
            .get("http://blocked.localtest/secret")
            .send()
            .await
            .expect("blocked request");
        assert_eq!(blocked.status(), reqwest::StatusCode::FORBIDDEN);
        let body: serde_json::Value = blocked.json().await.expect("json denial");
        assert_eq!(body["error"], "egress_blocked");
        assert_eq!(body["non_fatal"], true);
        assert_eq!(proxy.counts(), (1, 1));

        // Allow once permits exactly one call to blocked.localtest, then re-locks.
        proxy.apply_override("blocked.localtest", OverrideScope::AllowOnce);
        let once_ok = client
            .get("http://blocked.localtest/once")
            .send()
            .await
            .expect("once request");
        assert_eq!(once_ok.status(), reqwest::StatusCode::OK);

        let blocked_again = client
            .get("http://blocked.localtest/again")
            .send()
            .await
            .expect("again request");
        assert_eq!(blocked_again.status(), reqwest::StatusCode::FORBIDDEN);
        assert_eq!(proxy.counts(), (2, 2));

        let recorded = events.lock().expect("lock");
        assert_eq!(recorded.len(), 4);
        assert_eq!(recorded[0].verdict, PolicyVerdict::Allowed);
        assert_eq!(recorded[1].verdict, PolicyVerdict::Blocked);
        assert_eq!(recorded[2].override_scope, Some(OverrideScope::AllowOnce));
        assert_eq!(recorded[3].verdict, PolicyVerdict::Blocked);

        proxy.shutdown();
    }
}
