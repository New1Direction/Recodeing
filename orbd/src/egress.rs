//! Scoped, auditable egress for orbs (Spike 002C.2).
//!
//! Restricted orbs have no direct outbound network (they sit on an `--internal`
//! Docker network). This is an allowlisting HTTP `CONNECT` proxy on the host
//! that such orbs reach via the internal network gateway. A connection is
//! allowed only if an Active egress grant for the orb permits the target host
//! suffix; every attempt (allow or deny) is logged to `egress_log`.
//!
//! A runtime credential AND the current Docker endpoint must identify the
//! same Orb. Grants are rechecked while tunnels are open. Only public IPv4
//! HTTPS destinations are supported; resolution is checked before connecting.
use crate::host::{Host, NETWORK};
use crate::util::now_ms;
use anyhow::{Context, Result, bail};
use base64::Engine;
use rusqlite::params;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 7720;

/// True if `host` is covered by any suffix in `allow` (exact or dot-suffix).
pub fn allowed(allow: &[String], host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    allow.iter().any(|a| {
        let a = a
            .trim()
            .trim_start_matches("*.")
            .trim_end_matches('.')
            .to_ascii_lowercase();
        !a.is_empty() && (h == a || h.ends_with(&format!(".{a}")))
    })
}

struct Proxy {
    db: Mutex<rusqlite::Connection>,
}

impl Proxy {
    /// Return the actual matching grant, never an unrelated grant from a union.
    fn authorize(&self, orb: &str, token: &str, host: &str, port: u16) -> Option<String> {
        if port != 443 {
            return None;
        }
        let db = self.db.lock().unwrap();
        let (expected, owner, run): (String, String, Option<String>) = db.query_row(
            "SELECT token, coalesce(parent_orb, orb), run_id FROM egress_credentials WHERE orb = ?1 AND (expires_at IS NULL OR expires_at > ?2)",
            params![orb, now_ms()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?;
        if token.len() != expected.len()
            || token
                .bytes()
                .zip(expected.bytes())
                .fold(0, |n, (a, b)| n | (a ^ b))
                != 0
        {
            return None;
        }
        let mut st = db.prepare("SELECT id, allow FROM egress_grants WHERE orb = ?1 AND state = 'Active' AND expires_at > ?2 AND (?3 IS NULL OR run_id = ?3)").ok()?;
        let rows: Vec<(String, String)> = st
            .query_map(params![owner, now_ms(), run], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map(|it| it.flatten().collect())
            .unwrap_or_default();
        for (id, a) in rows {
            if let Ok(list) = serde_json::from_str::<Vec<String>>(&a)
                && allowed(&list, host)
            {
                return Some(id);
            }
        }
        None
    }

    fn log(
        &self,
        orb: Option<&str>,
        host: &str,
        port: u16,
        decision: &str,
        grant: Option<&str>,
        up: u64,
        down: u64,
    ) {
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO egress_log (at, orb, host, port, decision, grant_id, bytes_up, bytes_down) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![now_ms(), orb, host, port as i64, decision, grant, up as i64, down as i64],
        );
    }

    fn handle(self: &Arc<Self>, mut client: TcpStream) {
        let peer = client
            .peer_addr()
            .map(|a| a.ip().to_string())
            .unwrap_or_default();
        let _ = client.set_read_timeout(Some(Duration::from_secs(30)));
        // Read the request line + headers (we only act on CONNECT).
        let mut buf = Vec::new();
        let mut b = [0u8; 1024];
        let head = loop {
            match client.read(&mut b) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&b[..n]),
            }
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            if buf.len() > 16 * 1024 {
                return;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..head]);
        let line = headers.lines().next().unwrap_or("").to_string();
        let mut parts = line.split_whitespace();
        let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        if method != "CONNECT" {
            let _ =
                client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        let (host, port) = target.rsplit_once(':').unwrap_or((target, ""));
        let port: u16 = port.parse().unwrap_or(0);
        let orb = ip_to_orb_map().ok().and_then(|m| m.get(&peer).cloned());
        let Some(orb) = orb else {
            self.log(None, host, port, "deny", None, 0, 0);
            let resp = crate::egress_policy::structured_denial_http_response(
                None,
                host,
                port,
                "unknown orb endpoint",
            );
            let _ = client.write_all(&resp);
            return;
        };
        let auth: Vec<_> = headers
            .lines()
            .skip(1)
            .filter_map(|l| l.split_once(':'))
            .filter(|(k, _)| k.eq_ignore_ascii_case("proxy-authorization"))
            .collect();
        let decoded = auth
            .first()
            .filter(|_| auth.len() == 1)
            .and_then(|(_, v)| v.trim().strip_prefix("Basic "))
            .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
            .and_then(|v| String::from_utf8(v).ok())
            .unwrap_or_default();
        let (claimed, token) = decoded.split_once(':').unwrap_or(("", ""));
        let gid = if claimed == orb {
            self.authorize(&orb, token, host, port)
        } else {
            None
        };
        let Some(gid) = gid else {
            self.log(Some(&orb), host, port, "deny", None, 0, 0);
            let resp = crate::egress_policy::structured_denial_http_response(
                Some(&orb),
                host,
                port,
                "invalid credential or no active egress grant for host",
            );
            let _ = client.write_all(&resp);
            return;
        };
        // Pin the checked numeric addresses; do not resolve again when connecting.
        let addresses = (host, port)
            .to_socket_addrs()
            .map(|a| a.filter(|a| a.is_ipv4()).collect::<Vec<_>>())
            .unwrap_or_default();
        let local = local_addresses().unwrap_or_default();
        if addresses.is_empty()
            || local.is_empty()
            || addresses
                .iter()
                .any(|a| !public_ip(a.ip()) || local.contains(&a.ip()))
        {
            self.log(Some(&orb), host, port, "deny", Some(&gid), 0, 0);
            let _ =
                client.write_all(b"HTTP/1.1 403 Non-public target\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        let mut upstream = match addresses
            .iter()
            .find_map(|a| TcpStream::connect_timeout(a, Duration::from_secs(5)).ok())
        {
            Some(u) => u,
            None => {
                let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
                return;
            }
        };
        if self.authorize(&orb, token, host, port).is_none() {
            return;
        }
        if client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .is_err()
        {
            return;
        }
        if upstream.write_all(&buf[head + 4..]).is_err() {
            return;
        }
        let _ = client.set_read_timeout(None);
        let done_signal = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (p, signal_w, name, secret, destination) = (
            self.clone(),
            done_signal.clone(),
            orb.clone(),
            token.to_string(),
            host.to_string(),
        );
        let (a, b) = (client.try_clone().unwrap(), upstream.try_clone().unwrap());
        let watchdog = std::thread::spawn(move || {
            let (lock, cvar) = &*signal_w;
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            while !*guard {
                let (next_guard, _) = match cvar.wait_timeout(guard, Duration::from_millis(200)) {
                    Ok(res) => res,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard = next_guard;
                if *guard {
                    break;
                }
                drop(guard);
                if p.authorize(&name, &secret, &destination, port).is_none() {
                    let _ = a.shutdown(std::net::Shutdown::Both);
                    let _ = b.shutdown(std::net::Shutdown::Both);
                    break;
                }
                guard = match lock.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
        });
        let (up, down) = splice(client, upstream);
        if let Ok(mut g) = done_signal.0.lock() {
            *g = true;
            done_signal.1.notify_all();
        }
        let _ = watchdog.join();
        self.log(Some(&orb), host, port, "allow", Some(&gid), up, down);
    }
}

/// IPv6 is deliberately unsupported, including IPv4-mapped forms.
fn public_ip(ip: IpAddr) -> bool {
    let IpAddr::V4(v) = ip else { return false };
    let [a, b, c, _] = v.octets();
    !(v.is_private()
        || v.is_loopback()
        || v.is_link_local()
        || v.is_documentation()
        || a == 0
        || a >= 224
        || a == 100 && (64..128).contains(&b)
        || a == 192 && b == 0 && c == 0
        || a == 198 && (18..=19).contains(&b))
}

#[cfg(target_os = "linux")]
fn local_addresses() -> Result<Vec<IpAddr>> {
    const TTL: Duration = Duration::from_secs(10);
    static CACHE: OnceLock<RwLock<(Instant, Vec<IpAddr>)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new((Instant::now() - TTL, Vec::new())));
    if let Ok(guard) = cache.read()
        && guard.0.elapsed() < TTL
        && !guard.1.is_empty()
    {
        return Ok(guard.1.clone());
    }
    let o = std::process::Command::new("ip")
        .args(["-j", "address", "show"])
        .output()?;
    if !o.status.success() {
        bail!("cannot inspect host addresses");
    }
    let v: serde_json::Value = serde_json::from_slice(&o.stdout)?;
    let addrs: Vec<IpAddr> = v
        .as_array()
        .context("host addresses")?
        .iter()
        .flat_map(|a| a["addr_info"].as_array().into_iter().flatten())
        .filter_map(|a| a["local"].as_str()?.parse().ok())
        .collect();
    if let Ok(mut guard) = cache.write() {
        *guard = (Instant::now(), addrs.clone());
    }
    Ok(addrs)
}

#[cfg(target_os = "macos")]
fn local_addresses() -> Result<Vec<IpAddr>> {
    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut addrs) } != 0 {
        return Err(std::io::Error::last_os_error()).context("cannot inspect host addresses");
    }
    struct Guard(*mut libc::ifaddrs);
    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { libc::freeifaddrs(self.0) };
            }
        }
    }
    let _guard = Guard(addrs);
    let mut out = Vec::new();
    let mut cur = addrs;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        if !ifa.ifa_addr.is_null() {
            let addr = ifa.ifa_addr;
            let family = unsafe { (*addr).sa_family } as libc::c_int;
            if family == libc::AF_INET {
                // SAFETY: `getifaddrs` provides a valid `sockaddr_in` for `AF_INET`; `read_unaligned` avoids alignment assumptions.
                let sin = unsafe { std::ptr::read_unaligned(addr.cast::<libc::sockaddr_in>()) };
                out.push(IpAddr::V4(std::net::Ipv4Addr::from(u32::from_be(
                    sin.sin_addr.s_addr,
                ))));
            } else if family == libc::AF_INET6 {
                // SAFETY: `getifaddrs` provides a valid `sockaddr_in6` for `AF_INET6`; `read_unaligned` avoids alignment assumptions.
                let sin6 = unsafe { std::ptr::read_unaligned(addr.cast::<libc::sockaddr_in6>()) };
                out.push(IpAddr::V6(std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr)));
            }
        }
        cur = ifa.ifa_next;
    }
    Ok(out)
}

fn splice(a: TcpStream, b: TcpStream) -> (u64, u64) {
    let up = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let down = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (mut a1, mut b1) = (a.try_clone().unwrap(), b.try_clone().unwrap());
    let u2 = up.clone();
    let t = std::thread::spawn(move || {
        u2.store(
            std::io::copy(&mut a1, &mut b1).unwrap_or(0),
            std::sync::atomic::Ordering::SeqCst,
        );
        let _ = b1.shutdown(std::net::Shutdown::Write);
    });
    let (mut b2, mut a2) = (b, a);
    down.store(
        std::io::copy(&mut b2, &mut a2).unwrap_or(0),
        std::sync::atomic::Ordering::SeqCst,
    );
    let _ = a2.shutdown(std::net::Shutdown::Write);
    let _ = t.join();
    (
        up.load(std::sync::atomic::Ordering::SeqCst),
        down.load(std::sync::atomic::Ordering::SeqCst),
    )
}

/// Resolve the current Docker endpoints for this CONNECT. Short-lived verifiers
/// can appear or reuse an address between two requests from the same workspace.
pub fn ip_to_orb_map() -> Result<HashMap<String, String>> {
    inspect_endpoints(std::process::Command::new("docker"))
}

fn inspect_endpoints(mut docker: std::process::Command) -> Result<HashMap<String, String>> {
    let out = docker
        .args([
            "network",
            "inspect",
            "-f",
            "{{range .Containers}}{{.Name}} {{.IPv4Address}}\n{{end}}",
            NETWORK,
        ])
        .output()?;
    if !out.status.success() {
        bail!("cannot inspect isolated endpoints");
    }
    let mut m = HashMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some((name, cidr)) = line.trim().split_once(' ')
            && let Some(orb) = name.strip_prefix("orbd-")
            && let Some(ip) = cidr.split('/').next()
        {
            m.insert(ip.to_string(), orb.to_string());
        }
    }
    Ok(m)
}

/// Gateway IP of the internal network (the address orbs reach the proxy on).
pub fn internal_gateway(_home: &Path) -> Result<String> {
    crate::isolation::ensure()
}

pub fn serve(home: &Path, bind: Option<&str>) -> Result<()> {
    let addr = match bind {
        Some(b) => b.to_string(),
        None => format!("{}:{DEFAULT_PORT}", internal_gateway(home)?),
    };
    let ip: IpAddr = addr
        .rsplit_once(':')
        .context("bind must be IP:PORT")?
        .0
        .parse()
        .context("bind IP")?;
    if !(ip.is_loopback() || crate::runners::is_private_ip(&ip)) {
        bail!("refusing to bind the egress proxy to a public address ({addr})");
    }
    let listener = TcpListener::bind(&addr)
        .with_context(|| format!("bind {addr} (is another egress proxy running?)"))?;
    let conn = crate::coder::hconn(home)?;
    crate::util::exit_when_home_gone(home);
    conn.pragma_update(None, "busy_timeout", 5000)?;
    let proxy = Arc::new(Proxy {
        db: Mutex::new(conn),
    });
    eprintln!(
        "orbd egress proxy on http://{addr} (allowlisting CONNECT; orbs reach it via the internal gateway)"
    );
    for c in listener.incoming() {
        let Ok(c) = c else { continue };
        let p = proxy.clone();
        std::thread::spawn(move || p.handle(c));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Grants (operator / host)

pub fn grant(
    h: &Host,
    orb: &str,
    run_id: Option<&str>,
    allow: &[String],
    reason: Option<&str>,
    by: &str,
    ttl_secs: i64,
) -> Result<String> {
    h.must(orb)?;
    if ttl_secs <= 0 || ttl_secs > 86400 {
        bail!("egress lifetime must be 1..86400 seconds");
    }
    for a in allow {
        if a.trim().is_empty() || a.contains('/') || a.contains(':') {
            bail!("egress allow entries are bare host suffixes (e.g. registry.npmjs.org)");
        }
    }
    let id = format!("egr-{}", crate::util::nonce());
    h.conn.execute(
        "INSERT INTO egress_grants (id, orb, run_id, allow, reason, granted_by, created_at, expires_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, orb, run_id, serde_json::to_string(allow)?, reason, by, now_ms(), now_ms() + ttl_secs * 1000],
    )?;
    deliver(h, &h.must(orb)?)?;
    Ok(id)
}

pub fn revoke(h: &Host, id: &str) -> Result<bool> {
    Ok(h.conn.execute(
        "UPDATE egress_grants SET state = 'Revoked' WHERE id = ?1 AND state = 'Active'",
        [id],
    )? == 1)
}

/// Proxy env for an orb's commands if it has any active grant, else None.
pub fn proxy_env(h: &Host, orb: &str) -> Result<Option<HashMap<String, String>>> {
    let n: i64 = h.conn.query_row(
        "SELECT count(*) FROM egress_grants WHERE orb = ?1 AND state = 'Active' AND expires_at > ?2",
        params![orb, now_ms()],
        |r| r.get(0),
    )?;
    if n == 0 {
        return Ok(None);
    }
    h.conn.execute(
        "INSERT OR IGNORE INTO egress_credentials (orb, token) VALUES (?1, ?2)",
        params![
            orb,
            format!("{}{}", crate::util::nonce(), crate::util::nonce())
        ],
    )?;
    let token: String = h.conn.query_row(
        "SELECT token FROM egress_credentials WHERE orb = ?1",
        [orb],
        |r| r.get(0),
    )?;
    Ok(Some(environment(h, orb, &token)?))
}

/// A verifier cannot reuse the original Orb's credential. Its independent
/// endpoint gets a short-lived credential limited to this run's grants.
pub fn verifier_env(
    h: &Host,
    orb: &str,
    run: &str,
    endpoint: &str,
) -> Result<HashMap<String, String>> {
    let token = format!("{}{}", crate::util::nonce(), crate::util::nonce());
    h.conn.execute("INSERT OR REPLACE INTO egress_credentials (orb, token, parent_orb, run_id, expires_at) VALUES (?1,?2,?3,?4,?5)",
        params![endpoint, token, orb, run, now_ms() + 960_000])?;
    environment(h, endpoint, &token)
}

fn environment(h: &Host, orb: &str, token: &str) -> Result<HashMap<String, String>> {
    let gw = internal_gateway(&h.home)?;
    let url = format!("http://{orb}:{token}@{gw}:{DEFAULT_PORT}");
    Ok(HashMap::from([
        ("HTTP_PROXY".into(), url.clone()),
        ("HTTPS_PROXY".into(), url.clone()),
        ("http_proxy".into(), url.clone()),
        ("https_proxy".into(), url),
        ("NO_PROXY".into(), "localhost,127.0.0.1,::1".into()),
    ]))
}

/// Host-managed runtime file is on the existing state bind mount, not in images.
pub fn deliver(h: &Host, r: &crate::host::OrbRec) -> Result<()> {
    let path = h.orb_paths(r).runtime().join("egress.json");
    let env = proxy_env(h, &r.name)?.unwrap_or_default();
    crate::util::atomic_write(&path, &serde_json::to_vec(&env)?)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

pub fn withdraw(h: &Host, r: &crate::host::OrbRec) -> Result<()> {
    h.conn
        .execute("DELETE FROM egress_credentials WHERE orb = ?1", [&r.name])?;
    let path = h.orb_paths(r).runtime().join("egress.json");
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

pub fn recent_log(h: &Host, orb: Option<&str>, limit: usize) -> Result<Vec<serde_json::Value>> {
    let sql = "SELECT at, orb, host, port, decision, bytes_up, bytes_down FROM egress_log WHERE (?1 IS NULL OR orb = ?1) ORDER BY id DESC LIMIT ?2";
    let mut st = h.conn.prepare(sql)?;
    let rows = st.query_map(params![orb, limit as i64], |r| {
        Ok(serde_json::json!({ "at": r.get::<_, i64>(0)?, "orb": r.get::<_, Option<String>>(1)?, "host": r.get::<_, String>(2)?,
            "port": r.get::<_, i64>(3)?, "decision": r.get::<_, String>(4)?, "bytes_up": r.get::<_, Option<i64>>(5)?, "bytes_down": r.get::<_, Option<i64>>(6)? }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_matches_suffixes_only() {
        let allow = vec![
            "registry.npmjs.org".into(),
            "pypi.org".into(),
            "*.githubusercontent.com".into(),
        ];
        assert!(allowed(&allow, "registry.npmjs.org"));
        assert!(allowed(&allow, "pypi.org"));
        assert!(allowed(&allow, "raw.githubusercontent.com"));
        assert!(allowed(&allow, "files.pythonhosted.pypi.org"));
        assert!(!allowed(&allow, "evil.com"));
        assert!(!allowed(&allow, "notnpmjs.org"));
        assert!(!allowed(&allow, "npmjs.org.evil.com"));
        assert!(!allowed(&allow, "githubusercontent.com.evil.com"));
        assert!(!allowed(&[], "registry.npmjs.org"));
    }

    #[test]
    fn local_addresses_includes_loopback() {
        let addrs = local_addresses().expect("local_addresses must succeed");
        assert!(
            addrs.iter().any(|ip| ip.is_loopback()),
            "expected a loopback address in {addrs:?}"
        );
    }

    #[test]
    fn verification_sees_current_docker_endpoints() {
        // A verifier can start, exit and hand its IP to another container in seconds.
        let inspect = |rows: &str| {
            let mut docker = std::process::Command::new("sh");
            docker.args(["-c", "printf '%s\\n' \"$0\"", rows]);
            inspect_endpoints(docker).unwrap()
        };
        let orb = "orbd-demo 192.0.2.2/24";
        assert_eq!(inspect(orb).len(), 1);
        let started = inspect(&format!("{orb}\norbd-verify-a 192.0.2.3/24"));
        assert_eq!(started["192.0.2.3"], "verify-a");
        assert_eq!(inspect("orbd-verify-b 192.0.2.3/24")["192.0.2.3"], "verify-b");
        assert!(inspect("").is_empty());
        let mut unavailable = std::process::Command::new("sh");
        unavailable.args(["-c", "exit 1"]);
        assert!(inspect_endpoints(unavailable).is_err());
    }
}
