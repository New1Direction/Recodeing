//! Scoped, auditable egress for orbs (Spike 002C.2).
//!
//! Restricted orbs have no direct outbound network (they sit on an `--internal`
//! Docker network). This is an allowlisting HTTP `CONNECT` proxy on the host
//! that such orbs reach via the internal network gateway. A connection is
//! allowed only if an Active egress grant for the orb permits the target host
//! suffix; every attempt (allow or deny) is logged to `egress_log`.
//!
//! The orb is identified by its source IP (its address on the internal
//! network), which the host maps to an orb name. Binds to a private address
//! only.
use crate::host::{Host, INTERNAL_NETWORK};
use crate::util::now_ms;
use anyhow::{bail, Context, Result};
use rusqlite::params;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const DEFAULT_PORT: u16 = 7720;

/// True if `host` is covered by any suffix in `allow` (exact or dot-suffix).
pub fn allowed(allow: &[String], host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    allow.iter().any(|a| {
        let a = a.trim().trim_start_matches("*.").trim_end_matches('.').to_ascii_lowercase();
        !a.is_empty() && (h == a || h.ends_with(&format!(".{a}")))
    })
}

struct Proxy {
    db: Mutex<rusqlite::Connection>,
    /// orb-internal IP -> orb name, refreshed periodically.
    ip_map: Mutex<(HashMap<String, String>, i64)>,
}

impl Proxy {
    fn orb_for_ip(&self, ip: &str) -> Option<String> {
        let mut g = self.ip_map.lock().unwrap();
        if now_ms() - g.1 > 3_000 {
            if let Ok(m) = ip_to_orb_map() {
                *g = (m, now_ms());
            }
        }
        g.0.get(ip).cloned()
    }

    /// Active allowlist for an orb (union of its Active, unexpired grants).
    fn allowlist(&self, orb: &str) -> (Vec<String>, Option<String>) {
        let db = self.db.lock().unwrap();
        let mut st = match db.prepare("SELECT id, allow FROM egress_grants WHERE orb = ?1 AND state = 'Active' AND expires_at > ?2") {
            Ok(s) => s,
            Err(_) => return (vec![], None),
        };
        let rows: Vec<(String, String)> = st
            .query_map(params![orb, now_ms()], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|it| it.flatten().collect())
            .unwrap_or_default();
        let mut allow = vec![];
        let mut gid = None;
        for (id, a) in rows {
            gid.get_or_insert(id);
            if let Ok(list) = serde_json::from_str::<Vec<String>>(&a) {
                allow.extend(list);
            }
        }
        (allow, gid)
    }

    fn log(&self, orb: Option<&str>, host: &str, port: u16, decision: &str, grant: Option<&str>, up: u64, down: u64) {
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO egress_log (at, orb, host, port, decision, grant_id, bytes_up, bytes_down) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![now_ms(), orb, host, port as i64, decision, grant, up as i64, down as i64],
        );
    }

    fn handle(self: &Arc<Self>, mut client: TcpStream) {
        let peer = client.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
        let orb = self.orb_for_ip(&peer);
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
        let line = String::from_utf8_lossy(&buf[..head]).lines().next().unwrap_or("").to_string();
        let mut parts = line.split_whitespace();
        let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        if method != "CONNECT" {
            let _ = client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        let (host, port) = target.rsplit_once(':').unwrap_or((target, "443"));
        let port: u16 = port.parse().unwrap_or(443);
        let Some(orb) = orb else {
            self.log(None, host, port, "deny", None, 0, 0);
            let _ = client.write_all(b"HTTP/1.1 403 Unknown orb\r\nContent-Length: 0\r\n\r\n");
            return;
        };
        let (allow, gid) = self.allowlist(&orb);
        if !allowed(&allow, host) {
            self.log(Some(&orb), host, port, "deny", gid.as_deref(), 0, 0);
            let _ = client.write_all(b"HTTP/1.1 403 Not allowlisted for this orb\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        // Only connect to public hosts: never let an orb reach host-local services.
        let upstream = match TcpStream::connect((host, port)) {
            Ok(u) if up_ok(&u) => u,
            Ok(_) => {
                self.log(Some(&orb), host, port, "deny", gid.as_deref(), 0, 0);
                let _ = client.write_all(b"HTTP/1.1 403 Non-public target\r\nContent-Length: 0\r\n\r\n");
                return;
            }
            Err(_) => {
                let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
                return;
            }
        };
        if client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").is_err() {
            return;
        }
        let (up, down) = splice(client, upstream);
        self.log(Some(&orb), host, port, "allow", gid.as_deref(), up, down);
    }
}

/// Reject upstreams that resolved to a private/loopback address: a grant must
/// never become a path to the host's own services.
fn up_ok(u: &TcpStream) -> bool {
    match u.peer_addr().map(|a| a.ip()) {
        Ok(IpAddr::V4(v)) => !(v.is_private() || v.is_loopback() || v.is_link_local() || v.octets()[0] == 100 && (64..128).contains(&v.octets()[1])),
        Ok(IpAddr::V6(v)) => !(v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00 || (v.segments()[0] & 0xffc0) == 0xfe80),
        Err(_) => false,
    }
}

fn splice(a: TcpStream, b: TcpStream) -> (u64, u64) {
    let up = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let down = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (mut a1, mut b1) = (a.try_clone().unwrap(), b.try_clone().unwrap());
    let u2 = up.clone();
    let t = std::thread::spawn(move || {
        u2.store(std::io::copy(&mut a1, &mut b1).unwrap_or(0), std::sync::atomic::Ordering::SeqCst);
        let _ = b1.shutdown(std::net::Shutdown::Write);
    });
    let (mut b2, mut a2) = (b, a);
    down.store(std::io::copy(&mut b2, &mut a2).unwrap_or(0), std::sync::atomic::Ordering::SeqCst);
    let _ = a2.shutdown(std::net::Shutdown::Write);
    let _ = t.join();
    (up.load(std::sync::atomic::Ordering::SeqCst), down.load(std::sync::atomic::Ordering::SeqCst))
}

/// Map each orb's internal-network IP to its orb name.
pub fn ip_to_orb_map() -> Result<HashMap<String, String>> {
    let out = std::process::Command::new("docker")
        .args(["network", "inspect", "-f", "{{range .Containers}}{{.Name}} {{.IPv4Address}}\n{{end}}", INTERNAL_NETWORK])
        .output()?;
    let mut m = HashMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some((name, cidr)) = line.trim().split_once(' ') {
            if let Some(orb) = name.strip_prefix("orbd-") {
                if let Some(ip) = cidr.split('/').next() {
                    m.insert(ip.to_string(), orb.to_string());
                }
            }
        }
    }
    Ok(m)
}

/// Gateway IP of the internal network (the address orbs reach the proxy on).
pub fn internal_gateway(home: &Path) -> Result<String> {
    let h = Host::open(home)?;
    h.ensure_network()?;
    if crate::docker::docker(&["network", "inspect", INTERNAL_NETWORK]).is_err() {
        crate::docker::docker(&["network", "create", "--internal", "--label", "orbd.host=1", INTERNAL_NETWORK])?;
    }
    let gw = crate::docker::docker(&["network", "inspect", "-f", "{{(index .IPAM.Config 0).Gateway}}", INTERNAL_NETWORK])?;
    if gw.is_empty() {
        bail!("internal network has no gateway");
    }
    Ok(gw)
}

pub fn serve(home: &Path, bind: Option<&str>) -> Result<()> {
    let addr = match bind {
        Some(b) => b.to_string(),
        None => format!("{}:{DEFAULT_PORT}", internal_gateway(home)?),
    };
    let ip: IpAddr = addr.rsplit_once(':').context("bind must be IP:PORT")?.0.parse().context("bind IP")?;
    if !(ip.is_loopback() || crate::runners::is_private_ip(&ip)) {
        bail!("refusing to bind the egress proxy to a public address ({addr})");
    }
    let listener = TcpListener::bind(&addr).with_context(|| format!("bind {addr} (is another egress proxy running?)"))?;
    let conn = crate::coder::hconn(home)?;
    crate::util::exit_when_home_gone(home);
    conn.pragma_update(None, "busy_timeout", 5000)?;
    let proxy = Arc::new(Proxy {
        db: Mutex::new(conn),
        ip_map: Mutex::new((HashMap::new(), 0)),
    });
    eprintln!("orbd egress proxy on http://{addr} (allowlisting CONNECT; orbs reach it via the internal gateway)");
    for c in listener.incoming() {
        let Ok(c) = c else { continue };
        let p = proxy.clone();
        std::thread::spawn(move || p.handle(c));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Grants (operator / host)

pub fn grant(h: &Host, orb: &str, run_id: Option<&str>, allow: &[String], reason: Option<&str>, by: &str, ttl_secs: i64) -> Result<String> {
    h.must(orb)?;
    for a in allow {
        if a.trim().is_empty() || a.contains('/') || a.contains(':') {
            bail!("egress allow entries are bare host suffixes (e.g. registry.npmjs.org)");
        }
    }
    let id = format!("egr-{}", &crate::util::sha256_hex(format!("{orb}{}", now_ms()).as_bytes())[..10]);
    h.conn.execute(
        "INSERT INTO egress_grants (id, orb, run_id, allow, reason, granted_by, created_at, expires_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, orb, run_id, serde_json::to_string(allow)?, reason, by, now_ms(), now_ms() + ttl_secs * 1000],
    )?;
    Ok(id)
}

pub fn revoke(h: &Host, id: &str) -> Result<bool> {
    Ok(h.conn.execute("UPDATE egress_grants SET state = 'Revoked' WHERE id = ?1 AND state = 'Active'", [id])? == 1)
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
    let gw = internal_gateway(&h.home)?;
    let url = format!("http://{gw}:{DEFAULT_PORT}");
    Ok(Some(HashMap::from([
        ("HTTP_PROXY".into(), url.clone()),
        ("HTTPS_PROXY".into(), url.clone()),
        ("http_proxy".into(), url.clone()),
        ("https_proxy".into(), url),
        ("NO_PROXY".into(), "localhost,127.0.0.1,::1".into()),
    ])))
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
        let allow = vec!["registry.npmjs.org".into(), "pypi.org".into(), "*.githubusercontent.com".into()];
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
}
